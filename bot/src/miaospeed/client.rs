//! Runs Miaospeed backend requests and reports connection progress.

use std::sync::Arc;
use std::time::{Duration, Instant};

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::transport::TaskSocket;
use koipy_core::miaospeed::{
    MiaoSpeedTransport, SlaveRequest as ProtocolRequest, SlaveRequestMatrixEntry, SlaveRequestOptions, SlaveResponse,
    SocketFrame, SslParam, SslType, create_miaospeed_transport,
};

use super::connections::{ConnectionGuard, ConnectionRegistry};
use super::domain::{BackendError, BackendRunMetadata};
use super::progress::ProgressObserver;
use super::request::DEFAULT_BUILD_TOKEN;
use super::results::ResultAccumulator;
use super::task_types::{SlaveRuntimeOption, TaskResult};

#[derive(Debug, Default)]
pub struct PingResult {
    pub latency: f64,
    pub connect_ms: f64,
    pub error: &'static str,
    pub version: String,
}

/// Maximum wait for a ping response.
pub const PING_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Minimum time allowed between node results.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(180);

/// Shared observer for backend progress events.
pub type SharedObserver = Arc<dyn ProgressObserver>;

/// 客户端所需的本地化文案访问器（避免 client 直接依赖 AppState）。
pub trait LangTexts: Send + Sync {
    fn error(&self) -> &str;
    fn ws_conn_err5(&self) -> &str;
    fn ws_conn_err4(&self) -> &str;
    fn ws_conn_err6(&self) -> &str;
    fn no_backend_progress(&self) -> &str {
        "Backend produced no new node results"
    }
}

enum FrameAction {
    Continue,
    Progress(SlaveResponse),
    Complete,
}

/// Communicates with a Miaospeed backend during a task.
#[derive(Debug, Clone)]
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
    /// Most recent progress update from the backend.
    pub last_progress: Instant,
    pub realtime_flag: bool,
    pub realtime_flag2: bool,
    transport: MiaoSpeedTransport,
}

/// Checks whether a response field contains a nonempty or nonzero value.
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
    /// Creates a client for a backend task.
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
        request.Configs.patch_version();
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
        })
    }

    /// Enables topology processing with the supplied runtime settings.
    pub fn set_geo(&mut self, runtime: &SlaveRuntimeOption) {
        self.accumulator.set_geo(runtime.clone());
    }

    /// Computes the digest used in Miaospeed requests.
    pub fn hash_miaospeed(&self, token: &str, request: &str) -> String {
        let request_json = self.request.to_json();
        koipy_core::miaospeed::hash_ms(
            &self.buildtoken,
            if token.is_empty() { &self.token } else { token },
            if request.is_empty() { &request_json } else { request },
        )
    }

    /// Signs a request for the selected backend.
    pub fn sign_request(&mut self) -> String {
        let signed = self.request.signed(&self.token, &self.buildtoken);
        self.request = signed;
        self.request.Challenge.clone()
    }

    /// Starts the task and processes backend responses.
    pub async fn start(
        &mut self,
        task_key: &str,
        registry: &Arc<ConnectionRegistry>,
        observer: Option<SharedObserver>,
        lang: &dyn LangTexts,
    ) -> TaskResult {
        let _active = crate::ops::ActiveWork::Backend.track();
        let mut result = TaskResult {
            startTime: super::task_types::now_secs(),
            ..Default::default()
        };
        let mut error_text = String::new();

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
            if let Some(observer) = &observer {
                match tokio::time::timeout(Duration::from_secs(5), observer.on_error(self, &error_text)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(?error, "Backend error presentation failed"),
                    Err(_) => tracing::warn!("Backend error presentation timed out"),
                }
            }
        }
        result
    }

    /// Run a cancellable backend session.
    async fn run_session(
        &mut self,
        task_key: &str,
        registry: &Arc<ConnectionRegistry>,
        observer: &Option<SharedObserver>,
        lang: &dyn LangTexts,
    ) -> Result<(), BackendError> {
        let headers = vec![("User-Agent".to_string(), koipy_core::miaospeed::default_user_agent())];
        let (_guard, mut cancel_rx) = ConnectionGuard::new(registry.clone(), task_key);
        let mut socket = tokio::select! {
            _ = cancel_rx.recv() => return Err(BackendError::Cancelled),
            opened = self.transport.open(&headers) => opened.map_err(|error| BackendError::Connection(error.to_string()))?,
        };

        self.sign_request();
        self.last_progress = Instant::now();
        if std::env::var("KOIPY_DEBUG_WIRE").is_ok() {
            let json = self.request.to_json();
            let head: String = json.chars().take(600).collect();
            eprintln!("[wire→] len={} head={head}", json.len());
        }
        let sent = async {
            tokio::select! {
                _ = cancel_rx.recv() => return Err(BackendError::Cancelled),
                sent = tokio::time::timeout(Duration::from_secs(30), socket.send_text(self.request.to_json())) => {
                    sent.map_err(|_| BackendError::Connection("Request send timed out after 30 seconds".into()))?
                        .map_err(|error| BackendError::Connection(format!("send request failed: {error}")))?;
                }
            }
            Ok(())
        }
        .await;
        if let Err(error) = sent {
            socket.abort().await;
            return Err(error);
        }

        let window = self.progress_timeout();
        let mut watchdog = ProgressWatchdog::new(window);
        match self
            .read_frames(&mut socket, &mut cancel_rx, observer.as_deref(), lang, &mut watchdog)
            .await
        {
            Ok(()) => {
                socket.finish_clean().await;
                Ok(())
            }
            Err(error) => {
                socket.abort().await;
                if matches!(error, BackendError::Stalled(_)) && self.accumulator.try_recover_progress() {
                    tracing::warn!(task_key, "Recovered a complete result from backend progress");
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }

    async fn read_frames(
        &mut self,
        socket: &mut TaskSocket,
        cancel_rx: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
        observer: Option<&dyn ProgressObserver>,
        lang: &dyn LangTexts,
        watchdog: &mut ProgressWatchdog,
    ) -> Result<(), BackendError> {
        let mut view = None;
        let mut next_display = Instant::now();
        let mut last_count = None;
        loop {
            let Some(response) = self.next_progress(socket, cancel_rx, lang, watchdog).await? else {
                return Ok(());
            };
            let Some(observer) = observer else {
                continue;
            };
            if !socket.is_reverse() {
                tokio::select! {
                    _ = cancel_rx.recv() => return Err(BackendError::Cancelled),
                    () = tokio::time::sleep_until(watchdog.deadline) => return Err(watchdog.error(lang)),
                    result = observer.on_progress(self, &response) => {
                        if let Err(error) = result { tracing::warn!(?error, "Progress presentation failed"); }
                    }
                }
                continue;
            }

            // Keep consuming protocol frames while a single presentation is pending.
            let mut latest = Some(response);
            while let Some(response) = latest.take() {
                let completed = self.accumulator.completed_nodes();
                let milestone = last_count != Some(completed) && (completed == 1 || completed == self.nodes.len());
                if !milestone && Instant::now() < next_display {
                    break;
                }
                last_count = Some(completed);
                next_display = Instant::now() + Duration::from_millis(250);
                let display = view.get_or_insert_with(|| Box::new(self.clone()));
                display
                    .accumulator
                    .progress_data
                    .clone_from(&self.accumulator.progress_data);
                let presentation = observer.on_progress(display, &response);
                tokio::pin!(presentation);
                loop {
                    tokio::select! {
                        biased;
                        result = &mut presentation => {
                            if let Err(error) = result { tracing::warn!(?error, "Progress presentation failed"); }
                            break;
                        }
                        action = self.next_progress(socket, cancel_rx, lang, watchdog) => {
                            latest = action?;
                            if latest.is_none() { return Ok(()); }
                        }
                    }
                }
            }
        }
    }

    async fn next_progress(
        &mut self,
        socket: &mut TaskSocket,
        cancel_rx: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
        lang: &dyn LangTexts,
        watchdog: &mut ProgressWatchdog,
    ) -> Result<Option<SlaveResponse>, BackendError> {
        loop {
            let remaining = watchdog.remaining().ok_or_else(|| watchdog.error(lang))?;
            match socket.recv(Some(remaining), Some(cancel_rx)).await {
                SocketFrame::Text(text) => match self.handle_text(&text, lang)? {
                    FrameAction::Complete => return Ok(None),
                    FrameAction::Continue => {}
                    FrameAction::Progress(response) => {
                        watchdog.record(self.accumulator.completed_nodes());
                        return Ok(Some(response));
                    }
                },
                SocketFrame::Cancelled => return Err(BackendError::Cancelled),
                SocketFrame::Closed => return Err(BackendError::Connection(lang.ws_conn_err6().to_owned())),
                SocketFrame::Timeout => return Err(watchdog.error(lang)),
                SocketFrame::Binary => {}
            }
        }
    }

    fn progress_timeout(&self) -> Duration {
        let has_direction = |direction| {
            self.request
                .Options
                .Matrices
                .iter()
                .any(|matrix| matrix.Type.as_str().split('_').next() == Some(direction))
        };
        let download = if has_direction("SPEED") {
            self.request.Configs.DownloadDuration.max(0)
        } else {
            0
        };
        let upload = if has_direction("USPEED") {
            self.request.Configs.UploadDuration.max(0)
        } else {
            0
        };
        let seconds = download.saturating_add(upload).saturating_mul(2).saturating_add(30);
        SESSION_IDLE_TIMEOUT.max(Duration::from_secs(seconds as u64))
    }

    fn handle_text(&mut self, text: &str, lang: &dyn LangTexts) -> Result<FrameAction, BackendError> {
        if std::env::var("KOIPY_DEBUG_WIRE").is_ok() {
            let head: String = text.chars().take(600).collect();
            eprintln!("[wire←] len={} head={head}", text.len());
        }
        let data: serde_json::Value =
            serde_json::from_str(text).map_err(|e| BackendError::Protocol(format!("invalid websocket JSON: {e}")))?;
        let Some(obj) = data.as_object() else {
            return Ok(FrameAction::Continue);
        };
        if truthy_field(obj, "Result") {
            if self.accumulator.wants_geo() {
                self.accumulator.convert_geo_result(&data);
            } else {
                self.accumulator.convert_result(&SlaveResponse::from_obj(&data));
            }
            return Ok(FrameAction::Complete);
        }
        if truthy_field(obj, "Error") {
            let err = obj.get("Error").and_then(serde_json::Value::as_str).unwrap_or_default();
            return Err(BackendError::Remote(format!("{} {err}", lang.error())));
        }
        if obj.get("Progress").is_some_and(serde_json::Value::is_object) && truthy_field(obj, "Progress") {
            let response = SlaveResponse::from_obj(&data);
            self.accumulator.convert_progress(&response);
            return Ok(FrameAction::Progress(response));
        }
        Ok(FrameAction::Continue)
    }

    fn error_text(&self, err: &BackendError, lang: &dyn LangTexts) -> String {
        match err {
            BackendError::Remote(text) => text.clone(),
            BackendError::Cancelled => lang.ws_conn_err5().to_string(),
            BackendError::Protocol(text) | BackendError::Connection(text) | BackendError::Stalled(text) => {
                format!("{} {text}", lang.error())
            }
            BackendError::Configuration(text) => format!("{} {text}", lang.error()),
        }
    }

    pub async fn ping(&self) -> (i64, String) {
        let r = self.ping_result(Duration::from_secs(3), PING_READ_TIMEOUT).await;
        if r.error.is_empty() {
            ((r.latency.round() as i64).max(1), r.version)
        } else {
            (0, "N/A".into())
        }
    }

    pub async fn ping_result(&self, connect: Duration, response: Duration) -> PingResult {
        let headers = [("User-Agent".to_owned(), koipy_core::miaospeed::default_user_agent())];
        let start = Instant::now();
        let opened = self.transport.open_with_timeout(&headers, connect).await;
        let connect_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut result = PingResult {
            connect_ms,
            ..Default::default()
        };
        let mut socket = match opened {
            Ok(socket) => socket,
            Err(err) => {
                let reason = err.to_string();
                result.error = if reason.contains("timed out") {
                    "connect_timeout"
                } else if self.transport.is_reverse() {
                    let pool = koipy_core::miaospeed::reverse_pool::global_pool();
                    let id = self.slave.transport_key();
                    if !pool.registered(&id) {
                        "configuration"
                    } else if pool.connected_count(&id) > 0 {
                        "busy"
                    } else {
                        "unreachable"
                    }
                } else if reason.contains("HTTP error") {
                    "handshake"
                } else {
                    "unreachable"
                };
                return result;
            }
        };
        let request = self.request.signed(&self.token, &self.buildtoken).to_json();
        let start = Instant::now();
        let reply = tokio::time::timeout(response, async {
            socket.send_text(request).await.map_err(|_| "disconnected")?;
            loop {
                let text = match socket.recv(None, None).await {
                    SocketFrame::Text(text) => text,
                    SocketFrame::Timeout => return Err("response_timeout"),
                    _ => return Err("disconnected"),
                };
                let data: serde_json::Value = serde_json::from_str(&text).map_err(|_| "invalid_response")?;
                if !data.is_object() {
                    return Err("invalid_response");
                }
                if data.get("Error").is_some_and(|e| !e.is_null() && e != "") {
                    return Err("remote_error");
                }
                if let Some(r) = data.get("Result").filter(|r| !r.is_null()) {
                    if !r.as_object().is_some_and(|v| !v.is_empty()) {
                        return Err("invalid_response");
                    }
                    return Ok(SlaveResponse::from_obj(&data).MiaoSpeedVersion);
                }
            }
        })
        .await;
        match reply {
            Ok(Ok(version)) => {
                result.latency = (start.elapsed().as_secs_f64() * 1000.0).max(f64::EPSILON);
                result.version = version;
                socket.finish_clean().await;
            }
            failed => {
                result.error = match failed {
                    Ok(Err(reason)) => reason,
                    _ => "response_timeout",
                };
                socket.abort().await;
            }
        }
        result
    }

    /// Checks whether the backend connection is alive.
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
        client
            .ping_result(Duration::from_secs(3), PING_READ_TIMEOUT)
            .await
            .latency
            > 0.0
    }
}

struct ProgressWatchdog {
    window: Duration,
    deadline: tokio::time::Instant,
    completed: usize,
}

impl ProgressWatchdog {
    fn new(window: Duration) -> Self {
        Self {
            window,
            deadline: tokio::time::Instant::now() + window,
            completed: 0,
        }
    }

    fn record(&mut self, completed: usize) {
        if completed > self.completed {
            self.completed = completed;
            self.deadline = tokio::time::Instant::now() + self.window;
        }
    }

    fn remaining(&self) -> Option<Duration> {
        self.deadline
            .checked_duration_since(tokio::time::Instant::now())
            .filter(|remaining| !remaining.is_zero())
    }

    fn error(&self, lang: &dyn LangTexts) -> BackendError {
        BackendError::Stalled(format!("{} ({} s)", lang.no_backend_progress(), self.window.as_secs()))
    }
}

#[cfg(test)]
mod dispatch_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn watchdog_only_renews_when_completion_count_increases() {
        let window = Duration::from_secs(30);
        let mut watchdog = ProgressWatchdog::new(window);
        let expired = tokio::time::Instant::now() - window;
        watchdog.deadline = expired;
        watchdog.record(0);
        assert_eq!(watchdog.deadline, expired);
        assert!(watchdog.remaining().is_none());
        watchdog.record(1);
        let renewed = watchdog.deadline;
        assert!(renewed > expired);
        watchdog.record(1);
        watchdog.record(0);
        assert_eq!(watchdog.deadline, renewed);
    }

    fn obj(text: &str) -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_str::<serde_json::Value>(text)
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    /// Checks how empty and zero values are interpreted.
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
