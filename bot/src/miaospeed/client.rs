//! 对应 Python `bot/miaospeed/client.py`：单后端 WebSocket 协议客户端。
//!
//! 生命周期：拨号 → 签名 → 下发请求 JSON → 流式接收（Result/Error/Progress）。
//! 取消通过 [`ConnectionRegistry`] 的取消令牌实现；整体 300 秒超时对应
//! aiohttp `ClientTimeout(total=300)` 的默认会话上限。

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::{
    MiaoSpeedTransport, SlaveRequest as ProtocolRequest, SlaveRequestMatrixEntry, SlaveRequestOptions, SlaveResponse,
    SslParam, SslType, create_miaospeed_transport,
};

use super::connections::{ConnectionGuard, ConnectionRegistry};
use super::domain::{BackendError, BackendRunMetadata, IncomingMessage};
use super::progress::ProgressObserver;
use super::request::DEFAULT_BUILD_TOKEN;
use super::results::ResultAccumulator;
use super::task_types::{SlaveRuntimeOption, TaskResult};

/// ping 等结果帧的读超时上限（原版 `_PING_READ_TIMEOUT`）。
pub const PING_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 会话空闲上限：连续这么久一帧都收不到才判定异常。
///
/// 原版没有整体时限（aiohttp 的 WS 读循环不受 `ClientTimeout.total` 约束），
/// 节点多时一次任务可以跑十几分钟；这里只在**完全静默**时兜底。
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// 对应 `ProgressObserver` 的共享句柄。
pub type SharedObserver = Arc<dyn ProgressObserver>;

/// 关闭原因（对应原版 `ws.close(code=WSCloseCode.GOING_AWAY,
/// message=b"(EOF)The connection is closed by the peer.")`）。
const CLOSE_REASON: &str = "(EOF)The connection is closed by the peer.";

/// 优雅关闭 WebSocket：显式发 **1001 GOING_AWAY** 关闭帧，再收尾。
///
/// 直接 `sink.close()` 发出的是**不带状态码**的关闭帧，Go 后端（gorilla/websocket）
/// 会记成 `websocket: close 1005 (no status)`。原版这里带 1001 + 原因文本。
async fn close_going_away<S>(sink: &mut S)
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let frame = CloseFrame {
        code: CloseCode::Away,
        reason: CLOSE_REASON.into(),
    };
    if sink.send(Message::Close(Some(frame))).await.is_err() {
        return;
    }
    let _ = sink.close().await;
}

/// 客户端所需的本地化文案访问器（避免 client 直接依赖 AppState）。
pub trait LangTexts: Send + Sync {
    fn error(&self) -> &str;
    fn ws_conn_err4(&self) -> &str;
    fn ws_conn_err6(&self) -> &str;
}

/// 对应 `MiaoSpeedClient`。
#[derive(Debug)]
pub struct MiaoSpeedClient {
    pub slave: MiaoSpeedSlave,
    /// 协议请求（`start` 内部签名）。
    pub request: ProtocolRequest,
    pub nodes: Vec<serde_json::Value>,
    pub metadata: BackendRunMetadata,
    pub buildtoken: String,
    pub token: String,
    pub ssl_type: SslType,
    pub accumulator: ResultAccumulator,
    /// 进度节流状态（对应 `last_progress` / `realtime_flag` / `realtime_flag2`）。
    pub last_progress: Instant,
    pub realtime_flag: bool,
    pub realtime_flag2: bool,
    transport: MiaoSpeedTransport,
    is_reverse: bool,
}

/// Python `data.get(key)` 的真值语义：`null`/空串/空容器/0/False 为假。
///
/// 后端会在 Progress 帧里带 `"Result": null`、在正常帧里带 `"Error": ""`，
/// 用「键存在」判断会把它们误判成最终结果/错误（原版是 `if data.get(...)`）。
fn truthy_field(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(serde_json::Value::Object(o)) => !o.is_empty(),
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
    }
}

impl MiaoSpeedClient {
    /// 对应 `__init__`。
    ///
    /// slave 的 http 代理拨号当前未支持（`dial_ws` 无代理通道），与原版的
    /// 差异记录在交付报告。
    pub fn new(
        slave: MiaoSpeedSlave,
        mut request: ProtocolRequest,
        nodes: Vec<serde_json::Value>,
        metadata: BackendRunMetadata,
    ) -> Result<Self, BackendError> {
        if request.Options.Matrices.is_empty() {
            return Err(BackendError::Configuration(
                "SlaveRequest.Options.Matrices is empty".to_string(),
            ));
        }
        if !nodes.is_empty() && request.Nodes.is_empty() {
            request.Nodes = nodes
                .iter()
                .enumerate()
                .map(|(index, node)| koipy_core::miaospeed::SlaveRequestNode {
                    Name: index.to_string(),
                    Payload: match node {
                        serde_json::Value::String(s) => s.clone(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    },
                })
                .collect();
        }
        let transport = create_miaospeed_transport(&slave).map_err(|e| BackendError::Configuration(e.to_string()))?;
        let is_reverse = transport.is_reverse();
        // SSLType 由 TLS 配置决定（对应 `_resolve_ssl_type`）。
        let (tls, skip_verify) = match &transport {
            MiaoSpeedTransport::Ws(t) => (t.tls_config.tls, t.tls_config.skip_cert_verify),
            MiaoSpeedTransport::Reverse(t) => {
                let cfg = t.tls_config();
                (cfg.tls, cfg.skip_cert_verify)
            }
        };
        let ssl_type = if !tls {
            SslType::None
        } else if skip_verify {
            SslType::SelfSigned
        } else {
            SslType::Secure
        };
        let _ = matches!(transport.ssl_param(), SslParam::Off | SslParam::Context(_));
        let buildtoken = slave
            .buildtoken
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| DEFAULT_BUILD_TOKEN.to_string());
        let token = slave.token.clone().unwrap_or_default();
        let accumulator = ResultAccumulator::new(&request, &nodes);
        Ok(Self {
            slave,
            request,
            nodes,
            metadata,
            buildtoken,
            token,
            ssl_type,
            accumulator,
            last_progress: Instant::now(),
            realtime_flag: false,
            realtime_flag2: false,
            transport,
            is_reverse,
        })
    }

    /// geo 任务标记（对应 task 层 `contain_geo()` 判定后的分支）。
    pub fn set_geo(&mut self, runtime: &SlaveRuntimeOption) {
        self.accumulator.set_geo(runtime.clone());
    }

    /// 对应 `hash_miaospeed`。
    pub fn hash_miaospeed(&self, token: &str, request: &str) -> String {
        let request_json = self.request.to_json();
        koipy_core::miaospeed::hash_ms(
            &self.buildtoken,
            if token.is_empty() { &self.token } else { token },
            if request.is_empty() { &request_json } else { request },
        )
    }

    /// 对应 `sign_request`：原地签名，返回 Challenge。
    pub fn sign_request(&mut self) -> String {
        let signed = self.request.signed(&self.token, &self.buildtoken);
        self.request = signed;
        self.request.Challenge.clone()
    }

    /// 对应 `start`：完整执行一次任务并返回 `TaskResult`。
    ///
    /// 错误不外抛，写入 `result.data["error"]`（文案与原版一致）。
    pub async fn start(
        &mut self,
        task_key: &str,
        registry: &Arc<ConnectionRegistry>,
        observer: Option<SharedObserver>,
        lang: &dyn LangTexts,
    ) -> TaskResult {
        let mut result = TaskResult {
            startTime: super::task_types::now_secs(),
            ..Default::default()
        };
        let mut error_text = String::new();

        // 原版是 aiohttp 的 WS 读循环，**没有整体时限**（43 个节点顺序测速远超 300s）。
        // 这里只保留「长时间完全收不到帧」的空闲保护，避免后端静默挂死时永久卡住。
        match self.run_session(task_key, registry, &observer, lang).await {
            Ok(()) => {
                result.data = self.accumulator.take_final_result();
            }
            Err(err) => {
                error_text = self.error_text(&err, lang);
            }
        }

        result.endTime = super::task_types::now_secs();
        result.timeUsed = (result.endTime - result.startTime).max(0.0);
        if !error_text.is_empty() {
            result
                .data
                .insert("error".to_string(), serde_json::Value::String(error_text.clone()));
            if let Some(observer) = &observer
                && let Err(observer_error) = observer.on_error(self, &error_text).await
            {
                tracing::error!("MiaoSpeed error observer failed: {observer_error:?}");
            }
        }
        result
    }

    /// 单次会话：连接、握手、收发。连接成功后注册取消令牌；结果到达即返回。
    async fn run_session(
        &mut self,
        task_key: &str,
        registry: &Arc<ConnectionRegistry>,
        observer: &Option<SharedObserver>,
        lang: &dyn LangTexts,
    ) -> Result<(), BackendError> {
        let headers = vec![("User-Agent".to_string(), koipy_core::miaospeed::default_user_agent())];
        let ws = self
            .transport
            .connect(&headers)
            .await
            .map_err(|e| BackendError::Connection(e.to_string()))?;
        let (mut sink, mut stream) = ws.split();

        // 反向连接不进注册表（由反向池管理，MS-03 反向池未接入）。
        let mut cancel_rx: Option<mpsc::UnboundedReceiver<()>> = None;
        let _guard = if self.is_reverse {
            None
        } else {
            let (guard, rx) = ConnectionGuard::new(registry.clone(), task_key);
            cancel_rx = Some(rx);
            Some(guard)
        };

        self.sign_request();
        self.last_progress = Instant::now();
        if std::env::var("KOIPY_DEBUG_WIRE").is_ok() {
            let json = self.request.to_json();
            let head: String = json.chars().take(600).collect();
            eprintln!("[wire→] len={} head={head}", json.len());
        }
        sink.send(Message::text(self.request.to_json()))
            .await
            .map_err(|e| BackendError::Connection(format!("send request failed: {e}")))?;

        loop {
            let incoming =
                tokio::time::timeout(SESSION_IDLE_TIMEOUT, next_message(&mut stream, cancel_rx.as_mut())).await;
            let incoming = match incoming {
                Ok(incoming) => incoming,
                Err(_idle) => {
                    return Err(BackendError::Connection(format!(
                        "{}{}",
                        lang.ws_conn_err4(),
                        self.transport.port()
                    )));
                }
            };
            match incoming {
                // 用户点了「🛑中止测试」：必须**主动发 Close(GOING_AWAY)** 再收尾。
                // 原版是 `ws.close(code=WSCloseCode.GOING_AWAY)`；直接 drop socket 只会
                // 让 TCP 半关闭，后端收不到关闭帧就会把任务继续跑完（FIX-010）。
                IncomingMessage::Cancelled => {
                    close_going_away(&mut sink).await;
                    return Err(BackendError::Connection(lang.ws_conn_err6().to_string()));
                }
                IncomingMessage::Closed => {
                    return Err(BackendError::Connection(lang.ws_conn_err6().to_string()));
                }
                IncomingMessage::Binary | IncomingMessage::Other => continue,
                IncomingMessage::Text(text) => {
                    if self.handle_text(&text, observer.as_ref(), lang).await? {
                        break;
                    }
                }
            }
        }
        if !self.is_reverse {
            close_going_away(&mut sink).await;
        }
        Ok(())
    }

    /// 对应 `_receive_result` 的单帧处理；返回 `true` 表示结果帧已到达。
    async fn handle_text(
        &mut self,
        text: &str,
        observer: Option<&SharedObserver>,
        lang: &dyn LangTexts,
    ) -> Result<bool, BackendError> {
        if std::env::var("KOIPY_DEBUG_WIRE").is_ok() {
            let head: String = text.chars().take(600).collect();
            eprintln!("[wire←] len={} head={head}", text.len());
        }
        let data: serde_json::Value =
            serde_json::from_str(text).map_err(|e| BackendError::Protocol(format!("invalid websocket JSON: {e}")))?;
        let Some(obj) = data.as_object() else {
            return Ok(false);
        };
        if obj.is_empty() {
            return Ok(false);
        }
        if truthy_field(obj, "Result") {
            if self.accumulator.wants_geo() {
                self.accumulator.convert_geo_result(&data);
            } else {
                let response = SlaveResponse::from_obj(&data);
                self.accumulator.convert_result(&response);
            }
            return Ok(true);
        }
        if truthy_field(obj, "Error") {
            let err = obj.get("Error").and_then(serde_json::Value::as_str).unwrap_or_default();
            return Err(BackendError::Remote(format!("{} {err}", lang.error())));
        }
        if truthy_field(obj, "Progress") {
            let response = SlaveResponse::from_obj(&data);
            if response.Result.Results.is_empty() {
                self.accumulator.convert_progress(&response);
            }
            if let Some(observer) = observer {
                observer
                    .on_progress(self, &response)
                    .await
                    .map_err(|e| BackendError::Connection(format!("progress observer failed: {e:?}")))?;
            }
        }
        Ok(false)
    }

    fn error_text(&self, err: &BackendError, lang: &dyn LangTexts) -> String {
        match err {
            BackendError::Remote(text) => text.clone(),
            BackendError::Protocol(text) | BackendError::Connection(text) => {
                format!("{} {text}", lang.error())
            }
            BackendError::Configuration(text) => format!("{} {text}", lang.error()),
        }
    }

    /// 对应 `ping`：测延迟与版本；任何失败都返回 `(0, "N/A")`。
    pub async fn ping(&self) -> (i64, String) {
        let mut version = "N/A".to_string();
        let headers = vec![("User-Agent".to_string(), koipy_core::miaospeed::default_user_agent())];
        let started = Instant::now();
        let ws = match self.transport.connect(&headers).await {
            Ok(ws) => ws,
            Err(_) => return (0, version),
        };
        let (mut sink, mut stream) = ws.split();
        let signed = self.request.signed(&self.token, &self.buildtoken);
        if sink.send(Message::text(signed.to_json())).await.is_err() {
            return (0, version);
        }
        // 读到 Result 或超时为止：进度帧会先于结果到达，反向连接回池后
        // 在途结果不能被当作下一个任务的应答（原版同注释）。
        let deadline = Instant::now() + PING_READ_TIMEOUT;
        let mut data: Option<serde_json::Value> = None;
        while Instant::now() < deadline {
            let remaining = deadline - Instant::now();
            let next = tokio::time::timeout(remaining, stream.next()).await;
            let Ok(Some(Ok(message))) = next else {
                return (0, version);
            };
            let Message::Text(text) = message else {
                return (0, version);
            };
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) else {
                return (0, version);
            };
            let Some(obj) = parsed.as_object() else {
                continue;
            };
            if obj.is_empty() {
                continue;
            }
            if obj.contains_key("Result") {
                data = Some(parsed);
                break;
            }
            if obj.contains_key("Error") {
                return (0, version);
            }
        }
        let Some(data) = data else {
            return (0, version);
        };
        let response = SlaveResponse::from_obj(&data);
        if !response.MiaoSpeedVersion.is_empty() {
            version = response.MiaoSpeedVersion;
        }
        close_going_away(&mut sink).await;
        (started.elapsed().as_millis() as i64, version)
    }

    /// 对应 `isalive`：Ping 有延迟即认为存活。
    pub async fn is_alive(slave: &MiaoSpeedSlave) -> bool {
        let request = ProtocolRequest {
            Options: SlaveRequestOptions {
                Filter: String::new(),
                Matrices: vec![SlaveRequestMatrixEntry::ping()],
            },
            Basics: koipy_core::miaospeed::SlaveRequestBasics {
                ID: String::new(),
                Slave: String::new(),
                SlaveName: String::new(),
                Invoker: slave.invoker.clone().unwrap_or_default(),
                Version: String::new(),
            },
            ..Default::default()
        };
        let Ok(client) = MiaoSpeedClient::new(slave.clone(), request, Vec::new(), Default::default()) else {
            return false;
        };
        let (latency, _) = client.ping().await;
        latency > 0
    }
}

/// 从 ws 流读下一帧；取消令牌触发时返回 Closed。
async fn next_message(
    stream: &mut futures_util::stream::SplitStream<
        WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    >,
    cancel_rx: Option<&mut mpsc::UnboundedReceiver<()>>,
) -> IncomingMessage {
    let next = async {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => IncomingMessage::Text(text.to_string()),
            Some(Ok(Message::Binary(_))) => IncomingMessage::Binary,
            Some(Ok(_)) => IncomingMessage::Other,
            Some(Err(_)) | None => IncomingMessage::Closed,
        }
    };
    match cancel_rx {
        Some(rx) => tokio::select! {
            msg = next => msg,
            _ = rx.recv() => IncomingMessage::Cancelled,
        },
        None => next.await,
    }
}

#[cfg(test)]
mod dispatch_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn obj(text: &str) -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_str::<serde_json::Value>(text)
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    /// 后端 Progress 帧会带 `"Result": null`、正常帧带 `"Error": ""`：
    /// 必须按 Python 真值语义判定，否则会误判成最终结果/错误。
    #[test]
    fn truthiness_matches_python() {
        let progress = obj(r#"{"ID":"x","Result":null,"Error":"","Progress":{"Index":0}}"#);
        assert!(!truthy_field(&progress, "Result"), "null 为假");
        assert!(!truthy_field(&progress, "Error"), "空串为假");
        assert!(truthy_field(&progress, "Progress"), "非空映射为真");

        let final_frame = obj(r#"{"Result":{"Results":[{"ProxyInfo":{"Name":"n"}}]},"Error":""}"#);
        assert!(truthy_field(&final_frame, "Result"));
        assert!(!truthy_field(&final_frame, "Error"));

        let err_frame = obj(r#"{"Result":null,"Error":"boom"}"#);
        assert!(truthy_field(&err_frame, "Error"));
    }
}
