//! Exercises the reverse client against a local WebSocket server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use koipy_bot::miaospeed::client::{LangTexts, MiaoSpeedClient};
use koipy_bot::miaospeed::connections::ConnectionRegistry;
use koipy_bot::miaospeed::domain::BackendRunMetadata;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::reverse::ReverseSigner;
use koipy_core::miaospeed::reverse_pool::{ReverseEndpoint, ReverseEndpointConfig, global_pool};
use koipy_core::miaospeed::{SlaveRequest, SlaveRequestBasics, SlaveRequestMatrixEntry, SlaveRequestOptions};

const TOKEN: &str = "reverse-loopback-token";

struct FakeLang;

impl LangTexts for FakeLang {
    fn error(&self) -> &str {
        "❌错误:"
    }
    fn ws_conn_err5(&self) -> &str {
        "❌已取消:"
    }
    fn ws_conn_err4(&self) -> &str {
        "❌连接超时:"
    }
    fn ws_conn_err6(&self) -> &str {
        "❌连接断开:"
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hello_frame(nonce: &str) -> Value {
    let timestamp = now_secs();
    let signer = ReverseSigner::new(TOKEN, koipy_core::miaospeed::DEFAULT_BUILD_TOKEN);
    json!({
        "Type": "hello",
        "Protocol": "msr-v1",
        "Version": "4.7.4",
        "Nonce": nonce,
        "Timestamp": timestamp,
        "Sign": signer.hello(nonce, &timestamp.to_string()),
        "Role": "session",
    })
}

fn result_frame(version: &str) -> String {
    json!({
        "Result": {
            "Results": [{
                "Grouping": "",
                "ProxyInfo": {"Name": "n1", "Address": "1.2.3.4:443", "Type": "ss"},
                "InvokeDuration": 1,
                "Matrices": [{"Type": "TEST_PING_RTT", "Payload": "{\"Value\": 42}"}],
            }],
        },
        "MiaoSpeedVersion": version,
    })
    .to_string()
}

fn reverse_slave(slave_id: &str) -> MiaoSpeedSlave {
    MiaoSpeedSlave {
        id: Some(slave_id.to_string()),
        reverse: true,
        token: Some(TOKEN.to_string()),
        // 反向模式不需要 address；这里留着空值，确认客户端不会去拨它
        address: None,
        ..Default::default()
    }
}

fn ping_request() -> SlaveRequest {
    SlaveRequest {
        Options: SlaveRequestOptions {
            Filter: String::new(),
            Matrices: vec![SlaveRequestMatrixEntry::ping()],
        },
        Basics: SlaveRequestBasics {
            ID: "task-1".to_string(),
            Slave: "reverse".to_string(),
            SlaveName: "reverse".to_string(),
            Invoker: String::new(),
            Version: String::new(),
        },
        ..Default::default()
    }
}

/// 起一个只服务 `slave_id` 的反向端点，返回 (endpoint, 端口)。
async fn start_endpoint(slave_id: &str) -> (Arc<ReverseEndpoint>, u16) {
    let endpoint = Arc::new(ReverseEndpoint::new(Arc::clone(global_pool())));
    let port = endpoint
        .start(ReverseEndpointConfig {
            slave_id: slave_id.to_string(),
            token: TOKEN.to_string(),
            buildtoken: koipy_core::miaospeed::DEFAULT_BUILD_TOKEN.to_string(),
            listen: "127.0.0.1:0".to_string(),
            tls: false,
            cert_file: String::new(),
            key_file: String::new(),
            pool: 1,
        })
        .await
        .expect("反向端点应能监听");
    (endpoint, port)
}

/// 扮演后端：拨入 + 握手 + 按脚本应答，返回 ack 里的 SessionID。
async fn dial_in(port: u16, nonce: &str, replies: usize) -> String {
    let url = format!("ws://127.0.0.1:{port}/");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws.send(Message::text(hello_frame(nonce).to_string())).await.unwrap();
    let ack = ws.next().await.unwrap().unwrap();
    let ack: Value = serde_json::from_str(&ack.into_text().unwrap()).unwrap();
    assert_eq!(ack.get("Type").and_then(Value::as_str), Some("ack"));
    let session = ack
        .get("SessionID")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    tokio::spawn(async move {
        let mut answered = 0;
        while let Some(Ok(message)) = ws.next().await {
            match message {
                Message::Text(_) => {
                    if answered >= replies {
                        continue;
                    }
                    answered += 1;
                    if ws.send(Message::text(result_frame("9.9.9"))).await.is_err() {
                        return;
                    }
                }
                Message::Close(_) => return,
                _ => {}
            }
        }
    });
    session
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reverse_task_borrows_the_connection_and_returns_it() {
    let slave_id = "reverse-task-backend";
    let (endpoint, port) = start_endpoint(slave_id).await;
    let first_session = dial_in(port, "nonce-client-1", 2).await;

    // 等连接进池（握手是异步的）
    for _ in 0..40 {
        if global_pool().connected_count(slave_id) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(global_pool().connected_count(slave_id), 1, "握手后连接应进池");

    let registry = Arc::new(ConnectionRegistry::isolated());
    let mut client = MiaoSpeedClient::new(
        reverse_slave(slave_id),
        ping_request(),
        vec![json!({"name": "n1"})],
        BackendRunMetadata { index: 0, total: 1 },
    )
    .unwrap();

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client.start("task-1", &registry, None, &FakeLang),
    )
    .await
    .expect("反向任务应在超时前完成");
    assert!(result.data.get("error").is_none(), "不应有错误: {:?}", result.data);
    assert_eq!(result.data.get("TLS RTT"), Some(&json!([42])));
    assert_eq!(result.data.get("version"), Some(&json!("9.9.9")));
    // 跑完是归还，不是关闭
    assert_eq!(global_pool().connected_count(slave_id), 1, "干净跑完的连接必须回到池里");

    // 第二个任务：复用同一条连接（后端没有重新握手）
    let mut client = MiaoSpeedClient::new(
        reverse_slave(slave_id),
        ping_request(),
        vec![json!({"name": "n1"})],
        BackendRunMetadata { index: 0, total: 1 },
    )
    .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client.start("task-2", &registry, None, &FakeLang),
    )
    .await
    .expect("第二个反向任务应在超时前完成");
    assert!(result.data.get("error").is_none(), "不应有错误: {:?}", result.data);
    assert!(!first_session.is_empty());

    endpoint.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reverse_task_can_be_stopped_through_the_registry() {
    let slave_id = "reverse-cancel-backend";
    let (endpoint, port) = start_endpoint(slave_id).await;
    dial_in(port, "nonce-cancel-client", 0).await;

    for _ in 0..40 {
        if global_pool().connected_count(slave_id) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(global_pool().connected_count(slave_id), 1, "握手后连接应进池");

    let registry = Arc::new(ConnectionRegistry::isolated());
    let registry_for_task = registry.clone();
    let mut client = MiaoSpeedClient::new(
        reverse_slave(slave_id),
        ping_request(),
        vec![json!({"name": "n1"})],
        BackendRunMetadata { index: 0, total: 1 },
    )
    .unwrap();
    let task = tokio::spawn(async move {
        client
            .start("reverse-cancel-task", &registry_for_task, None, &FakeLang)
            .await
    });

    for _ in 0..80 {
        if registry.contains("reverse-cancel-task") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(registry.contains("reverse-cancel-task"), "反向会话应登记到取消表");

    let stop_text = registry.stop("reverse-cancel-task", 0);
    assert!(stop_text.is_empty(), "取消不应报错: {stop_text}");
    let result = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("反向任务应在取消后结束")
        .expect("任务不应 panic");
    let error = result.data.get("error").and_then(Value::as_str).unwrap_or("");
    assert_eq!(error, "❌已取消:");
    assert_eq!(global_pool().connected_count(slave_id), 0, "取消的连接不能回池");

    endpoint.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_without_a_dialled_backend_fails_without_hanging() {
    let slave_id = "reverse-idle-backend";
    let (endpoint, _port) = start_endpoint(slave_id).await;

    let registry = Arc::new(ConnectionRegistry::isolated());
    let mut client = MiaoSpeedClient::new(
        reverse_slave(slave_id),
        ping_request(),
        vec![json!({"name": "n1"})],
        BackendRunMetadata { index: 0, total: 1 },
    )
    .unwrap();

    // 借连接要等 15 秒超时：这里只验证它会走到错误路径（不 panic、不永久挂住），
    // 所以把整体时限放在超时之上一点。
    let result = tokio::time::timeout(
        Duration::from_secs(25),
        client.start("task-1", &registry, None, &FakeLang),
    )
    .await
    .expect("借连接超时后必须返回，而不是永久挂住");
    let error = result.data.get("error").and_then(Value::as_str).unwrap_or("");
    assert!(
        error.contains("no live reverse connection"),
        "错误文案应指向反向连接，实际: {error}"
    );

    endpoint.stop().await;
}

#[tokio::test]
async fn reverse_health_check_honors_timeout_and_distinguishes_busy_from_offline() {
    let key = "reverse-health";
    let (endpoint, port) = start_endpoint(key).await;
    let mut slave = reverse_slave(key);
    slave.id = None;
    slave.comment = key.to_owned();
    let client = MiaoSpeedClient::new(slave, ping_request(), Vec::new(), Default::default()).unwrap();
    let check = || {
        tokio::time::timeout(
            Duration::from_secs(1),
            client.ping_result(Duration::from_millis(50), Duration::from_secs(2)),
        )
    };
    assert_eq!(check().await.unwrap().error, "unreachable");
    dial_in(port, "health-busy", 0).await;
    let mut lease = global_pool().acquire(key, Duration::from_secs(1)).await.unwrap();
    assert_eq!(check().await.unwrap().error, "busy");
    assert_eq!(global_pool().demand_of(key), 1);
    lease.release();
    endpoint.stop().await;
    assert_eq!(check().await.unwrap().error, "configuration");
}

struct SlowObserver;

impl koipy_bot::miaospeed::progress::ProgressObserver for SlowObserver {
    fn on_progress<'a>(
        &'a self,
        _: &'a mut MiaoSpeedClient,
        _: &'a koipy_core::miaospeed::SlaveResponse,
    ) -> futures_util::future::BoxFuture<'a, Result<(), koipy_bot::miaospeed::domain::BackendError>> {
        Box::pin(std::future::pending())
    }

    fn on_error<'a>(
        &'a self,
        _: &'a mut MiaoSpeedClient,
        _: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<(), koipy_bot::miaospeed::domain::BackendError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn progress_presentation_never_blocks_the_final_result() {
    let key = "reverse-burst";
    let (endpoint, port) = start_endpoint(key).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/"))
        .await
        .unwrap();
    ws.send(Message::text(hello_frame("burst").to_string())).await.unwrap();
    assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
    let backend = tokio::spawn(async move {
        assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        for index in 0..64 {
            let progress = json!({"Progress":{"Index":index,"Record":{"ProxyInfo":{"Name":format!("n{index}")}}}});
            ws.send(Message::text(progress.to_string())).await.unwrap();
        }
        ws.send(Message::text(result_frame("4.7.4"))).await.unwrap();
        let _ = ws.next().await;
    });
    let nodes = (0..64).map(|i| json!({"name":format!("n{i}")})).collect();
    let mut client = MiaoSpeedClient::new(reverse_slave(key), ping_request(), nodes, Default::default()).unwrap();
    let registry = Arc::new(ConnectionRegistry::isolated());
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        client.start("burst", &registry, Some(Arc::new(SlowObserver)), &FakeLang),
    )
    .await
    .unwrap();
    assert_eq!(result.data.get("version"), Some(&json!("4.7.4")));
    assert!(
        client
            .accumulator
            .progress_data
            .values()
            .any(|v| v.as_array().is_some_and(|a| a.len() == 64))
    );
    assert_eq!(global_pool().idle_count(key), 1);
    endpoint.stop().await;
    backend.await.unwrap();
}

#[tokio::test]
#[ignore = "Set MIAOSPEED_EXE to run the local backend integration test"]
async fn real_reverse_backend_restores_parallel_leases_after_restart() {
    let key = "reverse-live";
    let (endpoint, port) = start_endpoint(key).await;
    let launch = || {
        let mut cmd = tokio::process::Command::new(std::env::var_os("MIAOSPEED_EXE").expect("MIAOSPEED_EXE"));
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        cmd.args([
            "server",
            "-connect",
            &format!("ws://127.0.0.1:{port}/reverse"),
            "-token",
            TOKEN,
        ])
        .current_dir(std::env::current_exe().unwrap().parent().unwrap())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
    };
    let client = MiaoSpeedClient::new(reverse_slave(key), ping_request(), Vec::new(), Default::default()).unwrap();
    let wait = Duration::from_secs(10);
    for _ in 0..2 {
        let mut backend = launch();
        let result = client.ping_result(wait, wait).await;
        assert_eq!(result.error, "");
        assert!(!result.version.is_empty());
        let mut first = global_pool().acquire(key, wait).await.unwrap();
        let mut second = global_pool().acquire(key, wait).await.unwrap();
        assert_eq!(global_pool().demand_of(key), 2);
        first.release();
        second.release();
        backend.kill().await.unwrap();
        tokio::time::timeout(wait, async {
            while global_pool().connected_count(key) != 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
    endpoint.stop().await;
}
