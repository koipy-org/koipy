//! Exercises backend communication against a local test server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use koipy_bot::miaospeed::client::{LangTexts, MiaoSpeedClient};
use koipy_bot::miaospeed::connections::ConnectionRegistry;
use koipy_bot::miaospeed::domain::{BackendError, BackendRunMetadata};
use koipy_bot::miaospeed::progress::ProgressObserver;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::{
    SlaveRequest, SlaveRequestBasics, SlaveRequestMatrixEntry, SlaveRequestOptions, SlaveResponse,
};

// ---------------------------------------------------------------------------
// 测试语言包与观察者
// ---------------------------------------------------------------------------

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

#[derive(Default)]
struct RecordingObserver {
    events: Mutex<Vec<String>>,
}

impl RecordingObserver {
    fn snapshot(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl ProgressObserver for RecordingObserver {
    fn on_progress<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        response: &'a SlaveResponse,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.events
                .lock()
                .unwrap()
                .push(format!("progress:{}", response.Progress.Index));
            Ok(())
        })
    }

    fn on_error<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        error: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.events.lock().unwrap().push(format!("error:{error}"));
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// fake server
// ---------------------------------------------------------------------------

/// 服务端脚本步骤：发一帧文本、挂住不回帧、或主动关闭。
#[derive(Clone)]
enum Step {
    Frame(String),
    Gate(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>),
    Hold,
    Close,
    /// 保持连接直到客户端关闭，并把收到的 Close 帧 (code, reason) 记到槽里。
    HoldRecordingClose(Arc<Mutex<Option<(u16, String)>>>),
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

fn progress_frame(index: i64) -> String {
    json!({
        "Progress": {
            "Index": index,
            "Queuing": 2,
            "Record": {
                "Grouping": "",
                "ProxyInfo": {"Name": "n1"},
                "Matrices": [],
            },
        },
    })
    .to_string()
}

/// 在 127.0.0.1 随机端口起 fake server；每条连接按同一脚本回帧。
async fn spawn_fake_server(script: Vec<Step>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let script = script.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                handle_conn(ws, script).await;
            });
        }
    });
    port
}

async fn handle_conn(ws: WebSocketStream<tokio::net::TcpStream>, script: Vec<Step>) {
    let (mut sink, mut stream) = ws.split();
    while let Some(Ok(msg)) = stream.next().await {
        if matches!(msg, Message::Text(_)) {
            break;
        }
    }
    for step in script {
        match step {
            Step::Frame(text) => {
                if sink.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            Step::Gate(arrived, resume) => {
                arrived.notify_one();
                resume.notified().await;
            }
            Step::Hold => {
                // 不回帧，等客户端取消/关闭。
                let _ = stream.next().await;
                return;
            }
            Step::Close => {
                let _ = sink.close().await;
                return;
            }
            Step::HoldRecordingClose(slot) => {
                while let Some(Ok(msg)) = stream.next().await {
                    if let Message::Close(Some(frame)) = msg {
                        *slot.lock().unwrap() = Some((u16::from(frame.code), frame.reason.to_string()));
                        return;
                    }
                }
                return;
            }
        }
    }
    // 脚本走完后保持读取，直到对端关闭。
    while let Some(Ok(_)) = stream.next().await {}
}

// ---------------------------------------------------------------------------
// 客户端构造辅助
// ---------------------------------------------------------------------------

fn loopback_slave(port: u16) -> MiaoSpeedSlave {
    MiaoSpeedSlave {
        address: Some(format!("127.0.0.1:{port}")),
        tls: false,
        token: Some("test-token".to_string()),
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
            Slave: "fake".to_string(),
            SlaveName: "fake".to_string(),
            Invoker: String::new(),
            Version: String::new(),
        },
        ..Default::default()
    }
}

fn make_client(port: u16) -> MiaoSpeedClient {
    MiaoSpeedClient::new(
        loopback_slave(port),
        ping_request(),
        vec![json!({"name": "n1"})],
        BackendRunMetadata { index: 0, total: 1 },
    )
    .unwrap()
}

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

#[tokio::test]
async fn configured_sequential_speed_waits_for_the_first_result() {
    use koipy_bot::miaospeed::{executor::install_task_executor, task_types::TaskRequest};
    use koipy_bot::state::{AppState, builtin_language};
    use koipy_core::config::KoiConfig;
    use koipy_core::types::items::ItemType;
    use tokio::sync::Notify;
    use tokio::time::{Duration, timeout};

    let config = KoiConfig::from_yaml_str("slaveConfig:\n  speedScheduling: sequential\n").unwrap();
    let state = AppState::new(config, builtin_language());
    install_task_executor(&state, Arc::new(ConnectionRegistry::new()), None);
    let executor = state.task_executor().unwrap();
    let mut request = TaskRequest::default();
    request.items.push(ItemType {
        name: "SPEED_AVERAGE".into(),
        script: None,
    });
    request
        .proxies
        .push(json!({"name":"n1", "type":"ss", "server":"example.org", "port":443}));
    let gates = [
        (Arc::new(Notify::new()), Arc::new(Notify::new())),
        (Arc::new(Notify::new()), Arc::new(Notify::new())),
    ];
    for (index, (arrived, resume)) in gates.iter().enumerate() {
        let port = spawn_fake_server(vec![
            Step::Frame(progress_frame(1)),
            Step::Gate(arrived.clone(), resume.clone()),
            Step::Frame(result_frame("v1")),
        ])
        .await;
        let mut slave = loopback_slave(port);
        slave.comment = format!("backend-{index}");
        slave.id = Some(slave.comment.clone());
        request.slaves.push(slave);
    }
    let task = tokio::spawn(async move { executor.execute(&mut request, "test", "test").await });
    let limit = Duration::from_secs(5);
    timeout(limit, gates[0].0.notified())
        .await
        .expect("first backend did not start");
    assert!(
        timeout(Duration::from_millis(150), gates[1].0.notified())
            .await
            .is_err(),
        "second backend started before the first result"
    );
    gates[0].1.notify_one();
    timeout(limit, gates[1].0.notified())
        .await
        .expect("second backend did not start");
    gates[1].1.notify_one();
    timeout(limit, task).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn start_receives_progress_and_result() {
    let port = spawn_fake_server(vec![Step::Frame(progress_frame(1)), Step::Frame(result_frame("9.9.9"))]).await;
    let registry = Arc::new(ConnectionRegistry::isolated());
    let observer = Arc::new(RecordingObserver::default());

    let mut client = make_client(port);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.start("task-1", &registry, Some(observer.clone()), &FakeLang),
    )
    .await
    .expect("start 应在超时前完成");

    assert!(result.data.get("error").is_none(), "不应有错误: {:?}", result.data);
    // 矩阵累积：TEST_PING_RTT → TLS RTT 列（PingAddress 默认 https）。
    assert_eq!(result.data.get("TLS RTT"), Some(&json!([42])));
    assert_eq!(result.data.get("节点名称"), Some(&json!(["n1"])));
    // 版本元数据。
    assert_eq!(result.data.get("version"), Some(&json!("9.9.9")));
    // 观察者收到了进度帧。
    assert_eq!(observer.snapshot(), vec!["progress:1".to_string()]);
}

#[tokio::test]
async fn start_error_frame_writes_result_error() {
    let port = spawn_fake_server(vec![Step::Frame(json!({"Error": "boom"}).to_string())]).await;
    let registry = Arc::new(ConnectionRegistry::isolated());
    let observer = Arc::new(RecordingObserver::default());

    let mut client = make_client(port);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.start("task-1", &registry, Some(observer.clone()), &FakeLang),
    )
    .await
    .expect("start 应在超时前完成");

    let error = result.data.get("error").and_then(Value::as_str).unwrap_or("");
    assert_eq!(error, "❌错误: boom");
    assert_eq!(observer.snapshot(), vec!["error:❌错误: boom".to_string()]);
}

#[tokio::test]
async fn start_closed_connection_reports_ws_err6() {
    let port = spawn_fake_server(vec![Step::Close]).await;
    let registry = Arc::new(ConnectionRegistry::isolated());

    let mut client = make_client(port);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.start("task-1", &registry, None, &FakeLang),
    )
    .await
    .expect("start 应在超时前完成");

    let error = result.data.get("error").and_then(Value::as_str).unwrap_or("");
    assert_eq!(error, "❌错误: ❌连接断开:");
}

#[tokio::test]
async fn registry_stop_cancels_running_session() {
    let port = spawn_fake_server(vec![Step::Hold]).await;
    let registry = Arc::new(ConnectionRegistry::isolated());
    let registry_for_task = registry.clone();
    let observer = Arc::new(RecordingObserver::default());
    let observer_for_task = observer.clone();

    let mut client = make_client(port);
    let task = tokio::spawn(async move {
        client
            .start("task-1", &registry_for_task, Some(observer_for_task), &FakeLang)
            .await
    });

    // 等会话注册完成再取消。
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let stop_text = registry.stop("task-1", 0);
    assert_ne!(stop_text, "❌无法找到对应的WebSocket连接", "会话应已注册");
    assert!(!stop_text.contains("❌"), "取消不应报错: {stop_text}");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("取消后会话应结束")
        .expect("任务不应 panic");

    let error = result.data.get("error").and_then(Value::as_str).unwrap_or("");
    assert_eq!(error, "❌已取消:");
    assert_eq!(observer.snapshot(), vec!["error:❌已取消:".to_string()]);
}

/// Checks that stopping a connection sends a going-away close frame.
#[tokio::test]
async fn registry_stop_sends_going_away_close_frame() {
    let slot: Arc<Mutex<Option<(u16, String)>>> = Arc::new(Mutex::new(None));
    let port = spawn_fake_server(vec![Step::HoldRecordingClose(slot.clone())]).await;
    let registry = Arc::new(ConnectionRegistry::isolated());
    let registry_for_task = registry.clone();

    let mut client = make_client(port);
    let task = tokio::spawn(async move { client.start("task-1", &registry_for_task, None, &FakeLang).await });

    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let stop_text = registry.stop("task-1", 0);
    assert!(!stop_text.contains("❌"), "取消不应报错: {stop_text}");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("取消后会话应结束")
        .expect("任务不应 panic");
    assert!(result.data.get("error").is_some(), "取消应结束任务");

    // 等 fake server 把 Close 帧读出来。
    let mut recorded = None;
    for _ in 0..50 {
        if let Some(v) = slot.lock().unwrap().clone() {
            recorded = Some(v);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (code, _reason) = recorded.expect("服务端应收到 Close 帧");
    assert_eq!(code, 1001, "关闭码必须是 GOING_AWAY(1001)，实际 {code}");
}

#[tokio::test]
async fn ping_measures_latency_and_version() {
    let port = spawn_fake_server(vec![Step::Frame(result_frame("9.9.9"))]).await;

    let client = make_client(port);
    let (latency, version) = tokio::time::timeout(std::time::Duration::from_secs(5), client.ping())
        .await
        .expect("ping 应在超时前完成");

    assert!(latency > 0, "回环延迟应大于 0");
    assert_eq!(version, "9.9.9");
}

#[tokio::test]
async fn ping_fails_fast_on_error_frame() {
    let port = spawn_fake_server(vec![Step::Frame(json!({"Error": "denied"}).to_string())]).await;

    let client = make_client(port);
    let (latency, version) = tokio::time::timeout(std::time::Duration::from_secs(5), client.ping())
        .await
        .expect("ping 应在超时前完成");

    assert_eq!(latency, 0);
    assert_eq!(version, "N/A");
}

#[tokio::test]
async fn ping_rejects_empty_results_and_separates_deadlines() {
    use std::time::Duration;
    for (step, expected) in [
        (Step::Frame(r#"{"Result":{}}"#.into()), "invalid_response"),
        (Step::Frame(r#"{"Error":"denied"}"#.into()), "remote_error"),
        (Step::Hold, "response_timeout"),
    ] {
        let port = spawn_fake_server(vec![step]).await;
        let result = make_client(port)
            .ping_result(Duration::from_secs(2), Duration::from_millis(250))
            .await;
        assert_eq!(result.error, expected);
        assert_eq!(result.latency, 0.0);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let result = make_client(listener.local_addr().unwrap().port())
        .ping_result(Duration::from_millis(100), Duration::from_secs(2))
        .await;
    assert_eq!(result.error, "connect_timeout");
}

#[tokio::test]
async fn consecutive_tasks_wait_for_the_peer_close_on_both_ip_families() {
    use tokio::time::{Duration, timeout};
    for bind in ["127.0.0.1:0", "[::1]:0"] {
        let listener = match TcpListener::bind(bind).await {
            Ok(listener) => listener,
            Err(e) if bind.starts_with('[') && e.kind() == std::io::ErrorKind::AddrNotAvailable => continue,
            Err(e) => panic!("loopback bind failed: {e}"),
        };
        let address = listener.local_addr().unwrap();
        let registry = Arc::new(ConnectionRegistry::isolated());
        for _ in 0..20 {
            let mut slave = loopback_slave(address.port());
            slave.address = Some(address.to_string());
            let mut client = MiaoSpeedClient::new(
                slave,
                ping_request(),
                vec![json!({"name":"n1"})],
                BackendRunMetadata { index: 0, total: 1 },
            )
            .unwrap();
            let task_registry = registry.clone();
            let mut task = tokio::spawn(async move { client.start("repeat", &task_registry, None, &FakeLang).await });
            timeout(Duration::from_secs(5), async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                assert!(matches!(socket.next().await, Some(Ok(Message::Text(_)))));
                socket.send(Message::text(result_frame("v1"))).await.unwrap();
                assert!(matches!(socket.next().await, Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == 1001));
                assert!(timeout(Duration::from_millis(5), &mut task).await.is_err());
                socket.flush().await.unwrap();
                let result = task.await.unwrap();
                assert!(result.data.get("error").is_none(), "{:?}", result.data);
                assert!(registry.is_empty());
            }).await.unwrap();
        }
    }
}

#[tokio::test]
async fn stop_during_upgrade_cancels_all_attempts() {
    use tokio::time::{Duration, timeout};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let registry = Arc::new(ConnectionRegistry::isolated());
    let task_registry = registry.clone();
    let mut client = make_client(listener.local_addr().unwrap().port());
    let task = tokio::spawn(async move { client.start("stalled", &task_registry, None, &FakeLang).await });
    let (_stream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(registry.stop("stalled", 0).is_empty());
    let result = timeout(Duration::from_secs(1), task).await.unwrap().unwrap();
    assert_eq!(result.data["error"], FakeLang.ws_conn_err5());
    assert!(registry.is_empty());
    assert!(timeout(Duration::from_secs(1), listener.accept()).await.is_err());
}
