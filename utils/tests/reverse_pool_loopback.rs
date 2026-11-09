//! 反向连接池回环测试（MS-05）。
//!
//! 扮演「miaospeed 后端」：主动拨入本侧的反向端点 → 发 `ReverseHello` →
//! 收 `ReverseAck` → 之后就是一条标准 msr-v1 连接。断言：
//!
//! - 签名正确才被接受，错误签名/重放被拒绝并收到 `ReverseError`；
//! - 任务能从池里借到连接、收发帧，归还后**复用同一条**（后端只看到一次握手）；
//! - 端点 `stop()` 会关掉池里的连接。
//!
//! 全部走 `127.0.0.1` 随机端口，不依赖真实后端。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use koipy_core::miaospeed::reverse::{ReverseAck, ReverseSigner};
use koipy_core::miaospeed::reverse_pool::{
    DEFAULT_REVERSE_POOL, ReverseEndpoint, ReverseEndpointConfig, ReversePool, SessionFrame,
};

const TOKEN: &str = "loopback-token";
const BACKEND: &str = "backend-loopback";

fn endpoint_config(pool_size: i64) -> ReverseEndpointConfig {
    ReverseEndpointConfig {
        slave_id: BACKEND.to_string(),
        token: TOKEN.to_string(),
        buildtoken: koipy_core::miaospeed::DEFAULT_BUILD_TOKEN.to_string(),
        // 端口 0：由内核分配，测试可以并行跑
        listen: "127.0.0.1:0".to_string(),
        tls: false,
        cert_file: String::new(),
        key_file: String::new(),
        pool: pool_size,
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hello_frame(nonce: &str, token: &str) -> (Value, String) {
    let timestamp = now_secs();
    let signer = ReverseSigner::new(token, koipy_core::miaospeed::DEFAULT_BUILD_TOKEN);
    let sign = signer.hello(nonce, &timestamp.to_string());
    let frame = json!({
        "Type": "hello",
        "Protocol": "msr-v1",
        "Version": "4.7.4",
        "Nonce": nonce,
        "Timestamp": timestamp,
        "Sign": sign,
        "Role": "session",
    });
    (frame, sign)
}

type BackendSocket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// 扮演后端：拨入 → 握手 → 返回已接受的连接与 ack。
async fn dial_and_handshake(port: u16, nonce: &str, token: &str) -> (BackendSocket, ReverseAck) {
    let url = format!("ws://127.0.0.1:{port}/");
    let (mut ws, _response) = tokio_tungstenite::connect_async(url).await.unwrap();
    let (frame, _sign) = hello_frame(nonce, token);
    ws.send(Message::text(frame.to_string())).await.unwrap();
    let ack = read_ack(&mut ws).await;
    (ws, ack)
}

async fn read_ack(ws: &mut BackendSocket) -> ReverseAck {
    let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("等 ack 超时")
        .expect("连接提前关闭")
        .expect("读帧失败");
    let Message::Text(text) = message else {
        panic!("ack 不是文本帧: {message:?}");
    };
    let raw: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(raw.get("Type").and_then(Value::as_str), Some("ack"), "{text}");
    ReverseAck::from_obj(&raw)
}

async fn read_error(ws: &mut BackendSocket) -> String {
    let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("等错误帧超时")
        .expect("连接提前关闭")
        .expect("读帧失败");
    let Message::Text(text) = message else {
        panic!("错误帧不是文本帧: {message:?}");
    };
    let raw: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(raw.get("Type").and_then(Value::as_str), Some("error"), "{text}");
    raw.get("Error").and_then(Value::as_str).unwrap_or_default().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_acks_and_serves_one_task_per_borrow() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let endpoint = ReverseEndpoint::new(std::sync::Arc::clone(&pool));
    let port = endpoint.start(endpoint_config(1)).await.expect("端点应能监听");
    assert!(endpoint.running());
    assert_eq!(endpoint.port(), Some(port));

    let (mut backend, ack) = dial_and_handshake(port, "nonce-happy-1", TOKEN).await;
    assert_eq!(ack.Name, "koipy");
    assert_eq!(ack.Protocol, "msr-v1");
    assert_eq!(ack.Pool, 1);
    assert!(ack.Control, "本侧必须声明支持控制链");
    assert!(!ack.SessionID.is_empty());
    // ack 的签名是 hash_ms(token, hello.Sign)
    let signer = ReverseSigner::new(TOKEN, koipy_core::miaospeed::DEFAULT_BUILD_TOKEN);
    let (_, hello_sign) = hello_frame("nonce-happy-1", TOKEN);
    assert_eq!(ack.Sign, signer.ack(&hello_sign));

    // 第一条任务：借连接 → 发请求 → 收结果 → 归还
    let mut lease = pool
        .acquire(BACKEND, Duration::from_secs(5))
        .await
        .expect("握手成功后应能借到连接");
    let first_id = lease.session().id.clone();
    backend.send(Message::text(r#"{"ID":"task-1"}"#)).await.unwrap();
    let frame = lease
        .session()
        .receive(Some(Duration::from_secs(5)))
        .await
        .expect("应收到任务帧");
    assert_eq!(frame, SessionFrame::Text(r#"{"ID":"task-1"}"#.to_string()));
    lease
        .session()
        .send_str(r#"{"Result":{"Results":[]},"Error":""}"#.to_string())
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), backend.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply.into_text().unwrap(), r#"{"Result":{"Results":[]},"Error":""}"#);
    lease.release();
    assert_eq!(pool.connected_count(BACKEND), 1, "干净归还后连接应回到池里");

    // 第二条任务：复用同一条连接（后端只握过一次手）
    let mut lease = pool
        .acquire(BACKEND, Duration::from_secs(5))
        .await
        .expect("归还的连接应可再次借出");
    assert_eq!(lease.session().id, first_id, "应当复用同一条反向连接");
    backend.send(Message::text(r#"{"ID":"task-2"}"#)).await.unwrap();
    let frame = lease
        .session()
        .receive(Some(Duration::from_secs(5)))
        .await
        .expect("复用连接应能收到第二帧");
    assert_eq!(frame, SessionFrame::Text(r#"{"ID":"task-2"}"#.to_string()));
    lease.release();

    endpoint.stop().await;
    assert!(!endpoint.running());
    assert_eq!(pool.connected_count(BACKEND), 0, "stop 之后池里不该还有连接");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_signature_is_rejected_with_a_reason() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let endpoint = ReverseEndpoint::new(std::sync::Arc::clone(&pool));
    let port = endpoint.start(endpoint_config(1)).await.unwrap();

    let url = format!("ws://127.0.0.1:{port}/");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    // 用错误的 token 签名：本侧必须拒绝并说明原因
    let (frame, _) = hello_frame("nonce-bad-sign", "wrong-token");
    ws.send(Message::text(frame.to_string())).await.unwrap();
    let reason = read_error(&mut ws).await;
    assert!(reason.contains("signature mismatch"), "{reason}");
    assert_eq!(pool.connected_count(BACKEND), 0);

    endpoint.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_hello_is_rejected() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let endpoint = ReverseEndpoint::new(std::sync::Arc::clone(&pool));
    let port = endpoint.start(endpoint_config(1)).await.unwrap();

    let nonce = format!("nonce-replay-{}", now_secs());
    let (mut first, ack) = dial_and_handshake(port, &nonce, TOKEN).await;
    assert_eq!(ack.Pool, 1);
    // 同一条连接再发一次同样的 hello：nonce 已用过
    let (frame, _) = hello_frame(&nonce, TOKEN);
    first.send(Message::text(frame.to_string())).await.unwrap();
    // 本侧握手完成后就不再读 hello，这里只是确认连接仍在；重放要在新连接上验
    let url = format!("ws://127.0.0.1:{port}/");
    let (mut second, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    second.send(Message::text(frame.to_string())).await.unwrap();
    let reason = read_error(&mut second).await;
    assert_eq!(reason, "replayed reverse hello");

    endpoint.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acquire_without_a_listener_reports_not_registered() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let error = pool
        .acquire("nobody", Duration::from_millis(50))
        .await
        .expect_err("没有监听器时不能借到连接");
    let text = error.to_string();
    assert!(text.contains("no reverse endpoint registered"), "{text}");
    assert!(text.contains("reverse=true"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acquire_times_out_when_the_backend_never_dials_in() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let endpoint = ReverseEndpoint::new(std::sync::Arc::clone(&pool));
    let _port = endpoint.start(endpoint_config(1)).await.unwrap();

    let error = pool
        .acquire(BACKEND, Duration::from_millis(200))
        .await
        .expect_err("后端没拨进来时借连接必须超时");
    let text = error.to_string();
    assert!(text.contains("no live reverse connection"), "{text}");

    endpoint.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_lease_does_not_return_the_connection_to_the_pool() {
    let pool = std::sync::Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None));
    let endpoint = ReverseEndpoint::new(std::sync::Arc::clone(&pool));
    let port = endpoint.start(endpoint_config(1)).await.unwrap();
    let (_backend, _ack) = dial_and_handshake(port, "nonce-drop", TOKEN).await;

    {
        let lease = pool.acquire(BACKEND, Duration::from_secs(5)).await.unwrap();
        // 不 release 直接 drop：这条连接算脏，必须关掉而不是回池
        drop(lease);
    }
    // 关闭是 spawn 到后台的，给它一点时间
    let mut pooled = pool.connected_count(BACKEND);
    for _ in 0..40 {
        if pooled == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        pooled = pool.connected_count(BACKEND);
    }
    assert_eq!(pooled, 0, "脏连接不能留在池里");

    endpoint.stop().await;
}
