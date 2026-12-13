//! 反向连接池服务端（对应 Python `bot/miaospeed/reverse.py`，协议 msr-v1）。
//!
//! 正常模式是 koipy 拨后端；反向模式是**后端拨入 koipy**（后端在 NAT 后面、
//! 而本侧有公网地址时用）。协议事实见 `docs/reverse-pool-plan.md` 第 2 节，
//! 关键三条：
//!
//! 1. 后端拨入后先发 `ReverseHello`；本侧校验签名（`hash_ms`）、时钟窗口与
//!    nonce 重放，然后回 `ReverseAck`（`Sign = hash_ms(token, hello.Sign)`）。
//! 2. 握手成功后这条连接就是一条标准 miaospeed WebSocket：任务借走、跑完
//!    **归还**，不要每个任务重连。
//! 3. `Role = "control"` 的连接是控制链，只承载 `ReverseScale`；池大小由本侧
//!    下发，后端用 `ReverseScaleAck` 回报实际生效值。
//!
//! 与 Python 实现的对应关系：
//!
//! | Python | 这里 |
//! | --- | --- |
//! | `ReverseEndpointConfig` / `_split_listen` | [`ReverseEndpointConfig`] / [`split_listen`] |
//! | `ReverseHandshake` / `_NonceCache` | [`ReverseHandshake`] / [`NonceCache`] |
//! | `ReverseSession`（泵 + ping 循环） | [`ReverseSession`]（读/写/心跳三个 task） |
//! | `ReverseConnectionPool` | [`ReversePool`] |
//! | `ReverseEndpoint`（aiohttp 监听） | [`ReverseEndpoint`]（tokio `TcpListener`） |
//! | `reverse_pool` 模块级单例 | [`global_pool`] |
//! | `reconcile_reverse_endpoints` | [`ReverseSupervisor::refresh`] |
//!
//! 有意差异（登记在 `docs/compat/known-issues.md`）：
//! - Python 用 `async with pool.acquire()` 归还连接；Rust 用 [`SessionLease`]：
//!   显式 [`SessionLease::release`] 表示「干净归还」，其余情况在 `Drop` 里按
//!   脏连接关闭（关闭动作 spawn 到后台，`Drop` 不能 await）。
//! - 服务端 TLS 用 rustls（Python 是 ssl），同样不校验客户端证书 —— 反向模式
//!   的认证就是握手签名，与后端实现一致。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::reverse::{
    DEFAULT_REVERSE_HEARTBEAT_SECS, ReverseAck, ReverseDecodeError, ReverseError, ReverseFrame, ReverseHello,
    ReverseScale, ReverseScaleAck, ReverseSigner, values,
};
use crate::config::model::MiaoSpeedSlave;
use crate::miaospeed::transport::{MiaoSpeedEndpoint, MiaoSpeedTlsConfig};

/// 每个反向后端默认监听地址（原版 `DEFAULT_REVERSE_LISTEN`）。
pub const DEFAULT_REVERSE_LISTEN: &str = "127.0.0.1:8766";
/// 默认池大小与硬上限。
pub const DEFAULT_REVERSE_POOL: i64 = 1;
pub const MAX_REVERSE_POOL: i64 = 16;
/// ack 里自报的名字（原版 `REVERSE_APP_NAME`）。
pub const REVERSE_APP_NAME: &str = "koipy";

const RECEIVE_FRAME_LIMIT: usize = 32;
const RECEIVE_BYTE_LIMIT: usize = 8 * 1024 * 1024;
static BUFFERED_BYTES: AtomicUsize = AtomicUsize::new(0);

pub fn buffered_bytes() -> usize {
    BUFFERED_BYTES.load(Ordering::Relaxed)
}

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// hello 时间戳允许的偏差（重放保护，不是同步要求）。
const HELLO_MAX_SKEW_SECS: f64 = 3600.0;
/// 超过这个偏差只告警，不拒绝。
const HELLO_DRIFT_WARN_SECS: f64 = 60.0;
/// 完全静默 `心跳 × 2` 判定链路已死（对齐后端 `readWindow = 2 * interval`）。
const READ_WINDOW_FACTOR: f64 = 2.0;
const MIN_READ_WINDOW: f64 = 30.0;
/// 心跳最快不低于这个值（后端侧 `reverseHeartbeatMinSecs` 同为 10）。
const MIN_PING_INTERVAL: f64 = 10.0;
/// 控制链读窗口：两个心跳间隔。
const CONTROL_READ_WINDOW: Duration = Duration::from_secs(60);
const SCALE_INTERVAL: Duration = Duration::from_secs(5);
/// 必须大于后端一轮 scale 往返（其后端 `reverseScaleReplyTimeout` = 5s）。
const SCALE_ACK_TIMEOUT: Duration = Duration::from_secs(10);
/// 需求下降后要持续这么久才缩池。
const SHRINK_HOLD: Duration = Duration::from_secs(60);
const RECLAIM_GRACE: Duration = Duration::from_millis(500);
const RECLAIM_ATTEMPTS: usize = 3;
/// 借连接的默认超时（原版 `_ACQUIRE_TIMEOUT`）。
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(15);
/// 本侧主动丢弃但希望后端重拨时的关闭码（1013 TRY_AGAIN_LATER）。
///
/// 后端把 1000/1001/1006 当「立刻重拨」，所以「池满 / 端点被替换」不能用正常码，
/// 否则会变成热重拨循环。
const BUSY_CLOSE: CloseCode = CloseCode::Again;
const SIGN_MISMATCH: &str = "handshake signature mismatch, check the token and the buildtoken of this backend";

/// 对应 `normalize_pool`：钳到 `[1, 16]`，非法值回默认。
pub fn normalize_pool(value: Option<i64>) -> i64 {
    match value {
        None => DEFAULT_REVERSE_POOL,
        Some(v) => v.clamp(DEFAULT_REVERSE_POOL, MAX_REVERSE_POOL),
    }
}

/// 把 `reverseListen` 解析成 `(host, port)`，容忍裸端口与 `:port` 简写。
pub fn split_listen(listen: &str) -> Result<(String, u16), String> {
    let raw = listen.trim();
    let raw = if raw.is_empty() { DEFAULT_REVERSE_LISTEN } else { raw };
    let patched = if let Some(rest) = raw.strip_prefix(':') {
        format!("127.0.0.1:{rest}")
    } else if raw.bytes().all(|b| b.is_ascii_digit()) {
        format!("127.0.0.1:{raw}")
    } else {
        raw.to_string()
    };
    let endpoint = MiaoSpeedEndpoint::from_address(Some(&patched), None).map_err(|e| e.to_string())?;
    let port = u16::try_from(endpoint.port).map_err(|_| format!("端口超出范围: {}", endpoint.port))?;
    Ok((endpoint.host, port))
}

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

/// 对应 `ReverseEndpointConfig`：一个反向监听器需要的全部信息 + 重载时的身份指纹。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseEndpointConfig {
    pub slave_id: String,
    pub token: String,
    pub buildtoken: String,
    pub listen: String,
    pub tls: bool,
    pub cert_file: String,
    pub key_file: String,
    pub pool: i64,
}

impl ReverseEndpointConfig {
    /// 对应 `from_slave`。
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Self {
        Self {
            slave_id: slave.transport_key(),
            token: slave.token.clone().unwrap_or_default(),
            buildtoken: slave
                .buildtoken
                .clone()
                .filter(|token| !token.is_empty())
                .unwrap_or_else(|| super::signature::DEFAULT_BUILD_TOKEN.to_string()),
            listen: if slave.reverseListen.trim().is_empty() {
                DEFAULT_REVERSE_LISTEN.to_string()
            } else {
                slave.reverseListen.clone()
            },
            tls: slave.reverseTLS,
            cert_file: slave.reverseCertFile.clone(),
            key_file: slave.reverseKeyFile.clone(),
            pool: DEFAULT_REVERSE_POOL,
        }
    }

    /// 重载时判断「配置有没有变」的指纹。
    pub fn fingerprint(&self) -> (String, String, String, bool, String, String, i64) {
        (
            self.token.clone(),
            self.buildtoken.clone(),
            self.listen.clone(),
            self.tls,
            self.cert_file.clone(),
            self.key_file.clone(),
            self.pool,
        )
    }

    pub fn listen_addr(&self) -> Result<(String, u16), String> {
        split_listen(&self.listen)
    }
}

// ---------------------------------------------------------------------------
// 握手
// ---------------------------------------------------------------------------

/// 对应 `_NonceCache`：有界 TTL 的 nonce 集合，用来拒绝重放。
#[derive(Debug)]
pub struct NonceCache {
    ttl: Duration,
    capacity: usize,
    seen: HashMap<String, std::time::Instant>,
}

impl NonceCache {
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl: ttl.max(Duration::from_secs(1)),
            capacity: capacity.max(1),
            seen: HashMap::new(),
        }
    }

    /// 返回 `true` 表示这个 nonce 之前见过（重放）。
    pub fn seen_before(&mut self, nonce: &str) -> bool {
        let now = std::time::Instant::now();
        if self.seen.contains_key(nonce) {
            return true;
        }
        if self.seen.len() >= self.capacity {
            self.seen.retain(|_, stamp| now.duration_since(*stamp) <= self.ttl);
            while self.seen.len() >= self.capacity {
                let Some(first) = self.seen.keys().next().cloned() else {
                    break;
                };
                self.seen.remove(&first);
            }
        }
        self.seen.insert(nonce.to_string(), now);
        false
    }
}

fn global_nonces() -> &'static Mutex<NonceCache> {
    static NONCES: OnceLock<Mutex<NonceCache>> = OnceLock::new();
    NONCES.get_or_init(|| Mutex::new(NonceCache::new(Duration::from_secs(3600), 4096)))
}

/// 对应 `ReverseHandshake`：一个端点的两段签名 + 时钟窗口 + 共享 nonce 缓存。
#[derive(Debug, Clone)]
pub struct ReverseHandshake {
    config: ReverseEndpointConfig,
    signer: ReverseSigner,
}

impl ReverseHandshake {
    pub fn new(config: ReverseEndpointConfig) -> Self {
        let signer = ReverseSigner::new(config.token.clone(), config.buildtoken.clone());
        Self { config, signer }
    }

    /// 对应 `ack`：接受一个后端时回的帧。
    pub fn ack(&self, hello: &ReverseHello, session_id: &str) -> ReverseAck {
        ReverseAck {
            Sign: self.signer.ack(&hello.Sign),
            Version: crate::VERSION.to_string(),
            Name: REVERSE_APP_NAME.to_string(),
            Timestamp: now_secs() as i64,
            SessionID: session_id.to_string(),
            Pool: if hello.is_control() { 0 } else { self.config.pool },
            // 告知支持控制链，让后端拨一条控制连接上来
            Control: true,
            ..Default::default()
        }
    }

    /// 对应 `error`。
    pub fn error(reason: &str) -> ReverseError {
        ReverseError {
            Error: reason.to_string(),
            ..Default::default()
        }
    }

    /// 对应 `verify`：可以接受返回 `Ok(())`，否则给出拒绝原因。
    ///
    /// [`ReverseDecodeError::Silent`] 表示「连错误帧都不回」，
    /// [`ReverseDecodeError::Rejected`] 表示原因可以回给对端。
    pub fn verify(&self, hello: &ReverseHello) -> Result<(), ReverseDecodeError> {
        if hello.Protocol != values::PROTOCOL_V1 {
            return Err(ReverseDecodeError::Rejected(format!(
                "invalid reverse hello, expected protocol {}",
                values::PROTOCOL_V1
            )));
        }
        if hello.Nonce.is_empty() {
            return Err(ReverseDecodeError::Rejected(
                "invalid reverse hello, empty nonce".to_string(),
            ));
        }
        // Sign 由对端提供；Python 的 compare_digest 遇到非 ASCII 会 TypeError
        if !hello.Sign.is_ascii() {
            return Err(ReverseDecodeError::Rejected(SIGN_MISMATCH.to_string()));
        }
        // 签名覆盖原始 Timestamp，所以先验签再解释时间戳
        let expected = self.signer.hello(&hello.Nonce, &timestamp_text(&hello.Timestamp));
        if !constant_time_eq(hello.Sign.as_bytes(), expected.as_bytes()) {
            return Err(ReverseDecodeError::Rejected(SIGN_MISMATCH.to_string()));
        }
        let Some(drift) = hello.timestamp_drift() else {
            return Err(ReverseDecodeError::Rejected(
                "invalid reverse hello, bad timestamp".to_string(),
            ));
        };
        if drift.abs() > HELLO_MAX_SKEW_SECS {
            return Err(ReverseDecodeError::Rejected(format!(
                "handshake timestamp is {drift:+.0}s off, allowed ±{HELLO_MAX_SKEW_SECS}s (check the clock on both hosts)"
            )));
        }
        if drift.abs() > HELLO_DRIFT_WARN_SECS {
            tracing::warn!(
                backend = %self.config.slave_id,
                drift_secs = drift,
                "反向端点：后端时钟偏差较大，超过 ±3600s 会被拒绝"
            );
        }
        let mut nonces = global_nonces().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if nonces.seen_before(&hello.Nonce) {
            return Err(ReverseDecodeError::Rejected("replayed reverse hello".to_string()));
        }
        Ok(())
    }
}

/// 签名用的时间戳文本：wire 上的原始形态（Go 用 `%d` 写，转 int 会破坏字节匹配）。
fn timestamp_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn session_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}{nanos:x}")
}

// ---------------------------------------------------------------------------
// 单条连接：读 / 写 / 心跳三个 task
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Cmd {
    Text(String),
    Ping,
    Pong(Vec<u8>),
    Close(CloseCode),
}

/// 借连接的任务看到的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionFrame {
    Text(String),
    Binary,
    /// 后端断开（或读窗口超时），这条连接已经不能再用。
    Closed,
}

struct BufferedFrame {
    frame: SessionFrame,
    bytes: usize,
    _permit: OwnedSemaphorePermit,
}

impl BufferedFrame {
    fn try_new(frame: SessionFrame, budget: &Arc<Semaphore>) -> Option<Self> {
        let bytes = match &frame {
            SessionFrame::Text(text) => text.len(),
            _ => 0,
        };
        let permit = Arc::clone(budget)
            .try_acquire_many_owned(u32::try_from(bytes).ok()?)
            .ok()?;
        BUFFERED_BYTES.fetch_add(bytes, Ordering::Relaxed);
        Some(Self {
            frame,
            bytes,
            _permit: permit,
        })
    }

    fn into_frame(mut self) -> SessionFrame {
        std::mem::replace(&mut self.frame, SessionFrame::Closed)
    }
}

impl Drop for BufferedFrame {
    fn drop(&mut self) {
        BUFFERED_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct ConnState {
    dead: AtomicBool,
    overflowed: AtomicBool,
    closed_tx: watch::Sender<bool>,
    closed_rx: watch::Receiver<bool>,
}

impl ConnState {
    fn new() -> Self {
        let (closed_tx, closed_rx) = watch::channel(false);
        Self {
            dead: AtomicBool::new(false),
            overflowed: AtomicBool::new(false),
            closed_tx,
            closed_rx,
        }
    }

    fn mark_dead(&self) {
        self.dead.store(true, Ordering::SeqCst);
        let _ = self.closed_tx.send(true);
    }

    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    async fn wait_closed(&self) {
        let mut rx = self.closed_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

/// 一条已握手的 WebSocket 连接：出站命令走 `cmd_tx`，入站帧由返回的接收端给出。
struct WsConn {
    cmd_tx: mpsc::Sender<Cmd>,
    state: Arc<ConnState>,
    tasks: Vec<JoinHandle<()>>,
}

impl WsConn {
    async fn close(&self, code: CloseCode) {
        if !self.state.is_dead() {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let _ = self.cmd_tx.send(Cmd::Close(code)).await;
                self.state.wait_closed().await;
            })
            .await;
            self.state.mark_dead();
        }
        for task in &self.tasks {
            task.abort();
        }
    }

    fn send_text(&self, text: String) -> bool {
        !self.state.is_dead() && self.cmd_tx.try_send(Cmd::Text(text)).is_ok()
    }

    async fn wait_closed(&self) {
        self.state.wait_closed().await;
    }
}

impl Drop for WsConn {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// 把 WebSocket 拆成三个 task：
///
/// - 写：串行化所有出站帧（文本 / ping / pong / close），WebSocket 的 sink 不是 `Sync`；
/// - 读：唯一的读者，把文本帧送进队列，并显式回 pong；
/// - 心跳（可选）：按协商间隔发 ping。后端的空闲判定依赖这个 ping ——
///   一条从不 ping 的连接会被它当成「未知活跃」，永远不会被缩容。
fn spawn_conn<S>(
    ws: WebSocketStream<S>,
    read_window: Duration,
    ping_interval: Option<Duration>,
) -> (WsConn, mpsc::Receiver<BufferedFrame>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut stream) = ws.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<Cmd>(RECEIVE_FRAME_LIMIT);
    let (frames_tx, frames) = mpsc::channel::<BufferedFrame>(RECEIVE_FRAME_LIMIT);
    let budget = Arc::new(Semaphore::new(RECEIVE_BYTE_LIMIT));
    let state = Arc::new(ConnState::new());

    // 写循环
    let writer = {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let cmd = tokio::select! {
                    biased;
                    () = state.wait_closed() => {
                        let _ = tokio::time::timeout(Duration::from_secs(2), sink.close()).await;
                        break;
                    }
                    cmd = cmd_rx.recv() => cmd,
                };
                let Some(cmd) = cmd else { break };
                let message = match cmd {
                    Cmd::Text(text) => Message::text(text),
                    Cmd::Ping => Message::Ping(Vec::new().into()),
                    Cmd::Pong(data) => Message::Pong(data.into()),
                    Cmd::Close(code) => Message::Close(Some(CloseFrame {
                        code,
                        reason: "".into(),
                    })),
                };
                let closing = matches!(message, Message::Close(_));
                if sink.send(message).await.is_err() {
                    break;
                }
                if closing {
                    let _ = sink.close().await;
                    break;
                }
            }
            state.mark_dead();
        })
    };

    // 读循环
    let reader = {
        let state = Arc::clone(&state);
        let cmd_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                let incoming = tokio::select! {
                    biased;
                    () = state.wait_closed() => break,
                    message = tokio::time::timeout(read_window, stream.next()) => message,
                };
                let frame = match incoming {
                    Err(_elapsed) => {
                        tracing::warn!(
                            seconds = read_window.as_secs(),
                            "反向会话：读窗口内没有任何帧，判定链路已死"
                        );
                        break;
                    }
                    Ok(None) => break,
                    Ok(Some(Err(_error))) => break,
                    Ok(Some(Ok(message))) => match message {
                        Message::Text(text) => SessionFrame::Text(text.to_string()),
                        Message::Binary(_) => SessionFrame::Binary,
                        Message::Ping(data) => {
                            if cmd_tx.try_send(Cmd::Pong(data.to_vec())).is_err() {
                                break;
                            }
                            continue;
                        }
                        Message::Pong(_) | Message::Frame(_) => continue,
                        Message::Close(_) => break,
                    },
                };
                if !BufferedFrame::try_new(frame, &budget).is_some_and(|frame| frames_tx.try_send(frame).is_ok()) {
                    state.overflowed.store(true, Ordering::Release);
                    tracing::warn!(
                        frame_limit = RECEIVE_FRAME_LIMIT,
                        byte_limit = RECEIVE_BYTE_LIMIT,
                        "Closing reverse connection after receive buffer overflow"
                    );
                    break;
                }
            }
            state.mark_dead();
        })
    };

    let mut tasks = vec![writer, reader];
    if let Some(interval) = ping_interval {
        let cmd_tx = cmd_tx.clone();
        let state = Arc::clone(&state);
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = state.wait_closed() => break,
                    () = tokio::time::sleep(interval) => {},
                }
                if cmd_tx.try_send(Cmd::Ping).is_err() {
                    state.mark_dead();
                    break;
                }
            }
        }));
    }

    (WsConn { cmd_tx, state, tasks }, frames)
}

// ---------------------------------------------------------------------------
// 会话
// ---------------------------------------------------------------------------

/// 对应 `ReverseSession`：一条后端拨入的连接 + 借还语义。
///
/// `released` 是**每次借用**的许可，不是一次性闩锁：`borrow()` 会把它清掉，
/// 否则一条曾经干净跑完的连接会永远「看起来干净」，把被取消/超时任务的脏连接
/// 放回池里，后端在跑的那些请求的迟到帧就会被当成下一个任务的应答。
pub struct ReverseSession {
    pub id: String,
    pub slave_id: String,
    arrival: AtomicI64,
    released: AtomicBool,
    conn: WsConn,
    frames: tokio::sync::Mutex<mpsc::Receiver<BufferedFrame>>,
}

impl std::fmt::Debug for ReverseSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReverseSession")
            .field("id", &self.id)
            .field("slave_id", &self.slave_id)
            .field("alive", &self.alive())
            .field("released", &self.released())
            .finish()
    }
}

impl ReverseSession {
    pub fn alive(&self) -> bool {
        !self.conn.state.is_dead()
    }

    pub fn released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }

    pub fn borrow(&self) {
        self.released.store(false, Ordering::SeqCst);
    }

    pub fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }

    pub async fn send_str(&self, text: String) -> Result<(), String> {
        if self.conn.send_text(text) {
            Ok(())
        } else {
            Err("reverse connection is closed".to_string())
        }
    }

    /// 下一帧；`timeout` 为 `None` 表示一直等（后端断开时会收到 [`SessionFrame::Closed`]）。
    pub async fn receive(&self, timeout: Option<Duration>) -> Option<SessionFrame> {
        let mut frames = self.frames.lock().await;
        let frame = match timeout {
            None => frames.recv().await,
            Some(limit) => tokio::time::timeout(limit, frames.recv()).await.ok().flatten(),
        };
        if self.conn.state.overflowed.load(Ordering::Acquire) {
            frames.close();
            while frames.try_recv().is_ok() {}
            return Some(SessionFrame::Closed);
        }
        frame.map(BufferedFrame::into_frame)
    }

    pub async fn close(&self, code: CloseCode) {
        self.conn.close(code).await;
        if self.conn.state.overflowed.load(Ordering::Acquire) {
            let mut frames = self.frames.lock().await;
            frames.close();
            while frames.try_recv().is_ok() {}
        }
    }

    pub async fn wait_closed(&self) {
        self.conn.wait_closed().await;
    }
}

// ---------------------------------------------------------------------------
// 连接池
// ---------------------------------------------------------------------------

/// 借连接失败的原因（文案对齐原版，运维能直接照做）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReversePoolError {
    #[error(
        "backend '{slave_id}' has no reverse endpoint registered; enable reverse=true on this slave and restart koipy"
    )]
    NotRegistered { slave_id: String },
    #[error(
        "no live reverse connection for backend '{slave_id}' after {timeout}s; check that miaospeed runs with -connect and that the tokens match, and that the backend accepted the pool size this endpoint asked it for"
    )]
    NoConnection { slave_id: String, timeout: u64 },
}

#[derive(Debug, Default)]
struct PoolInner {
    queues: HashMap<String, VecDeque<Arc<ReverseSession>>>,
    budget: HashMap<String, i64>,
    in_use: HashMap<String, i64>,
    waiters: HashMap<String, i64>,
    arrivals: HashMap<String, i64>,
    /// 每次 `register` 递增；借还时比对，防止「重载后旧连接被放回新池」。
    generation: HashMap<String, u64>,
}

/// 对应 `ReverseConnectionPool`：按 slave id 保存已握手的后端连接。
///
/// 一个 key 在端点服务期间是 `registered` 的，任务据此区分「这个后端没有反向
/// 监听器」和「监听器在，但后端还没拨进来」。
#[derive(Debug)]
pub struct ReversePool {
    inner: Mutex<PoolInner>,
    max_per_slave: i64,
    max_total: Option<i64>,
    notify: tokio::sync::Notify,
}

impl ReversePool {
    pub fn new(max_per_slave: i64, max_total: Option<i64>) -> Self {
        let max_per_slave = normalize_pool(Some(max_per_slave));
        Self {
            inner: Mutex::new(PoolInner::default()),
            max_per_slave,
            max_total: max_total.map(|total| total.max(max_per_slave)),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolInner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn budget_locked(&self, inner: &PoolInner, slave_id: &str) -> i64 {
        inner.budget.get(slave_id).copied().unwrap_or(self.max_per_slave)
    }

    fn total_locked(&self, inner: &PoolInner) -> usize {
        if let Some(total) = self.max_total {
            return total as usize;
        }
        if inner.queues.is_empty() {
            return self.max_per_slave as usize;
        }
        inner
            .queues
            .keys()
            .map(|slave_id| self.budget_locked(inner, slave_id))
            .sum::<i64>() as usize
    }

    pub fn registered(&self, slave_id: &str) -> bool {
        self.lock().queues.contains_key(slave_id)
    }

    /// 注册一个后端；返回 `true` 表示是新注册（之前没有）。
    pub fn register(&self, slave_id: &str) -> bool {
        let mut inner = self.lock();
        if inner.queues.contains_key(slave_id) {
            return false;
        }
        inner.queues.insert(slave_id.to_string(), VecDeque::new());
        inner.budget.entry(slave_id.to_string()).or_insert(self.max_per_slave);
        inner.in_use.insert(slave_id.to_string(), 0);
        inner.waiters.insert(slave_id.to_string(), 0);
        inner.arrivals.insert(slave_id.to_string(), 0);
        let next = inner.generation.get(slave_id).copied().unwrap_or(0) + 1;
        inner.generation.insert(slave_id.to_string(), next);
        true
    }

    pub fn unregister(&self, slave_id: &str) {
        let mut inner = self.lock();
        inner.queues.remove(slave_id);
        inner.budget.remove(slave_id);
        inner.arrivals.remove(slave_id);
        inner.in_use.remove(slave_id);
        inner.waiters.remove(slave_id);
        inner.generation.remove(slave_id);
    }

    fn generation_of(&self, slave_id: &str) -> u64 {
        self.lock().generation.get(slave_id).copied().unwrap_or(0)
    }

    pub fn budget_of(&self, slave_id: &str) -> i64 {
        let inner = self.lock();
        self.budget_locked(&inner, slave_id)
    }

    pub fn set_initial_budget(&self, slave_id: &str, budget: i64) {
        self.lock()
            .budget
            .insert(slave_id.to_string(), normalize_pool(Some(budget)));
    }

    pub fn set_budget(&self, slave_id: &str, budget: i64) {
        self.lock()
            .budget
            .insert(slave_id.to_string(), normalize_pool(Some(budget)));
    }

    /// 需求 = 正在借用 + 正在等待。
    pub fn demand_of(&self, slave_id: &str) -> i64 {
        let inner = self.lock();
        inner.in_use.get(slave_id).copied().unwrap_or(0) + inner.waiters.get(slave_id).copied().unwrap_or(0)
    }

    fn note_waiting(&self, slave_id: &str, delta: i64) {
        let mut inner = self.lock();
        if let Some(value) = inner.waiters.get_mut(slave_id) {
            *value = (*value + delta).max(0);
        }
    }

    fn note_borrowed(&self, slave_id: &str, delta: i64) {
        let mut inner = self.lock();
        if let Some(value) = inner.in_use.get_mut(slave_id) {
            *value = (*value + delta).max(0);
        }
    }

    pub fn pooled_count(&self) -> usize {
        self.lock().queues.values().map(VecDeque::len).sum()
    }

    pub fn connected_count(&self, slave_id: &str) -> usize {
        self.lock().queues.get(slave_id).map_or(0, VecDeque::len)
    }

    /// 所有后端共享的上限：未显式配置时等于各后端预算之和。
    pub fn max_total(&self) -> usize {
        let inner = self.lock();
        self.total_locked(&inner)
    }

    pub fn can_accept(&self, slave_id: &str) -> bool {
        let inner = self.lock();
        let Some(queue) = inner.queues.get(slave_id) else {
            return false;
        };
        let budget = self.budget_locked(&inner, slave_id);
        let pooled: usize = inner.queues.values().map(VecDeque::len).sum();
        (queue.len() as i64) < budget && pooled < self.total_locked(&inner)
    }

    /// 放回池里；返回 `false` 表示放不下（调用方要关掉它）。
    pub fn put(&self, slave_id: &str, session: Arc<ReverseSession>) -> bool {
        let mut inner = self.lock();
        let Some(queue) = inner.queues.get(slave_id) else {
            return false;
        };
        let budget = self.budget_locked(&inner, slave_id);
        let pooled: usize = inner.queues.values().map(VecDeque::len).sum();
        if (queue.len() as i64) >= budget || pooled >= self.total_locked(&inner) {
            return false;
        }
        if session.arrival.load(Ordering::SeqCst) == 0 {
            let next = inner.arrivals.get(slave_id).copied().unwrap_or(0) + 1;
            inner.arrivals.insert(slave_id.to_string(), next);
            session.arrival.store(next, Ordering::SeqCst);
        }
        if let Some(queue) = inner.queues.get_mut(slave_id) {
            queue.push_back(session);
        }
        drop(inner);
        self.notify.notify_one();
        true
    }

    /// 忘掉一条池里的连接（例如它自己死了）。
    pub fn discard(&self, slave_id: &str, session: &Arc<ReverseSession>) -> bool {
        let mut inner = self.lock();
        let Some(queue) = inner.queues.get_mut(slave_id) else {
            return false;
        };
        let before = queue.len();
        queue.retain(|pooled| !Arc::ptr_eq(pooled, session));
        queue.len() != before
    }

    /// 清掉池里已经死掉的连接，返回清掉的条数。
    pub fn purge_dead(&self, slave_id: &str) -> usize {
        let mut inner = self.lock();
        let Some(queue) = inner.queues.get_mut(slave_id) else {
            return 0;
        };
        let before = queue.len();
        queue.retain(|session| session.alive());
        before - queue.len()
    }

    /// 取走最新的 `count` 条空闲连接（缩容用），保留最老的。
    pub fn take_newest_idle(&self, slave_id: &str, count: usize) -> Vec<Arc<ReverseSession>> {
        if count == 0 {
            return Vec::new();
        }
        let mut inner = self.lock();
        let Some(queue) = inner.queues.get_mut(slave_id) else {
            return Vec::new();
        };
        let mut pooled: Vec<Arc<ReverseSession>> = queue.drain(..).collect();
        pooled.sort_by_key(|session| session.arrival.load(Ordering::SeqCst));
        let keep = pooled.len().saturating_sub(count);
        let chosen = pooled.split_off(keep);
        queue.extend(pooled);
        chosen
    }

    /// 关闭并忘记一个后端的全部连接（对应 `drop`）。
    pub async fn drop_slave(&self, slave_id: &str) {
        let sessions: Vec<Arc<ReverseSession>> = {
            let mut inner = self.lock();
            let drained = inner
                .queues
                .remove(slave_id)
                .map(|queue| queue.into_iter().collect())
                .unwrap_or_default();
            inner.budget.remove(slave_id);
            inner.arrivals.remove(slave_id);
            inner.in_use.remove(slave_id);
            inner.waiters.remove(slave_id);
            inner.generation.remove(slave_id);
            drained
        };
        for session in sessions {
            session.close(BUSY_CLOSE).await;
        }
        self.notify.notify_waiters();
    }

    /// 对应 `acquire`：借一条连接（带超时）。
    pub async fn acquire(
        self: &Arc<Self>,
        slave_id: &str,
        timeout: Duration,
    ) -> Result<SessionLease, ReversePoolError> {
        if !self.registered(slave_id) {
            return Err(ReversePoolError::NotRegistered {
                slave_id: slave_id.to_string(),
            });
        }
        let started = std::time::Instant::now();
        self.note_waiting(slave_id, 1);
        let outcome = loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break None;
            }
            let candidate = {
                let mut inner = self.lock();
                let generation = inner.generation.get(slave_id).copied().unwrap_or(0);
                let mut found = None;
                if let Some(queue) = inner.queues.get_mut(slave_id) {
                    while let Some(session) = queue.pop_front() {
                        if session.alive() {
                            found = Some(session);
                            break;
                        }
                    }
                }
                found.map(|session| (session, generation))
            };
            if let Some((session, generation)) = candidate {
                session.borrow();
                break Some((session, generation));
            }
            // 等一小会儿再查：`Notify` 的 permit 只保证「至少被叫醒一次」，
            // 用短超时兜底，避免 put 与 wait 之间的窗口把等待者饿死。
            let _ = tokio::time::timeout(remaining.min(Duration::from_millis(200)), self.notify.notified()).await;
        };
        self.note_waiting(slave_id, -1);
        let Some((session, generation)) = outcome else {
            return Err(ReversePoolError::NoConnection {
                slave_id: slave_id.to_string(),
                timeout: timeout.as_secs(),
            });
        };
        self.note_borrowed(slave_id, 1);
        Ok(SessionLease {
            session,
            slave_id: slave_id.to_string(),
            pool: Arc::clone(self),
            generation,
            finished: false,
        })
    }

    pub async fn shutdown(&self) {
        let drained: Vec<Arc<ReverseSession>> = {
            let mut inner = self.lock();
            let sessions: Vec<Arc<ReverseSession>> = inner.queues.drain().flat_map(|(_, queue)| queue).collect();
            inner.budget.clear();
            inner.arrivals.clear();
            inner.in_use.clear();
            inner.waiters.clear();
            inner.generation.clear();
            sessions
        };
        for session in drained {
            session.close(BUSY_CLOSE).await;
        }
        self.notify.notify_waiters();
    }
}

/// 借用句柄：显式 [`SessionLease::release`] 表示「干净归还」，否则 `Drop` 里按
/// 脏连接关闭（关闭动作 spawn 到后台，`Drop` 不能 await）。
pub struct SessionLease {
    session: Arc<ReverseSession>,
    slave_id: String,
    pool: Arc<ReversePool>,
    generation: u64,
    finished: bool,
}

impl std::fmt::Debug for SessionLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionLease")
            .field("session", &self.session.id)
            .field("slave_id", &self.slave_id)
            .field("finished", &self.finished)
            .finish()
    }
}

impl SessionLease {
    pub fn session(&self) -> &Arc<ReverseSession> {
        &self.session
    }

    /// 干净归还：连接回到池里给下一个任务。
    pub fn release(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.session.release();
        self.pool.note_borrowed(&self.slave_id, -1);
        let replaced = self.pool.generation_of(&self.slave_id) != self.generation;
        if !replaced && self.pool.put(&self.slave_id, Arc::clone(&self.session)) {
            tracing::debug!(session = %self.session.id, "反向会话已归还到池");
            return;
        }
        // 放不回去（池满 / 端点被替换）：希望后端退避，而不是立刻重拨回同一个拒绝
        let busy = replaced || !self.pool.can_accept(&self.slave_id);
        let session = Arc::clone(&self.session);
        tokio::spawn(async move {
            session.close(if busy { BUSY_CLOSE } else { CloseCode::Normal }).await;
        });
    }

    /// 主动关闭这条连接（脏连接、取消、出错）。
    pub async fn close(&mut self, code: CloseCode) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.pool.note_borrowed(&self.slave_id, -1);
        self.session.close(code).await;
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.pool.note_borrowed(&self.slave_id, -1);
        let busy = self.pool.generation_of(&self.slave_id) != self.generation || !self.pool.can_accept(&self.slave_id);
        let session = Arc::clone(&self.session);
        // Drop 里不能 await：把关闭动作交给运行时
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                session.close(if busy { BUSY_CLOSE } else { CloseCode::Normal }).await;
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 监听端点
// ---------------------------------------------------------------------------

type ControlLinks = Arc<Mutex<Vec<Arc<WsConn>>>>;

struct EndpointInner {
    config: Option<ReverseEndpointConfig>,
    bound_port: Option<u16>,
    /// `stop()` 期间为真：此时完成握手的连接要被拒绝，而不是被塞进一个已经
    /// 不存在的端点。
    closing: Arc<AtomicBool>,
    accept_task: Option<JoinHandle<()>>,
    close_tx: Option<watch::Sender<bool>>,
    control_links: ControlLinks,
}

/// 对应 `ReverseEndpoint`：一个反向后端的监听器。
pub struct ReverseEndpoint {
    pool: Arc<ReversePool>,
    inner: Mutex<EndpointInner>,
}

impl std::fmt::Debug for ReverseEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReverseEndpoint")
            .field("key", &self.key())
            .field("port", &self.port())
            .finish()
    }
}

impl ReverseEndpoint {
    pub fn new(pool: Arc<ReversePool>) -> Self {
        Self {
            pool,
            inner: Mutex::new(EndpointInner {
                config: None,
                bound_port: None,
                closing: Arc::new(AtomicBool::new(false)),
                accept_task: None,
                close_tx: None,
                control_links: Arc::new(Mutex::new(Vec::new())),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, EndpointInner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn key(&self) -> String {
        self.lock()
            .config
            .as_ref()
            .map(|config| config.slave_id.clone())
            .unwrap_or_default()
    }

    /// 实际绑定的端口（配置成 0 时与配置值不同）。
    pub fn port(&self) -> Option<u16> {
        self.lock().bound_port
    }

    pub fn running(&self) -> bool {
        self.lock().config.is_some()
    }

    pub fn config(&self) -> Option<ReverseEndpointConfig> {
        self.lock().config.clone()
    }

    /// 对应 `start`：绑定端口并开始接受后端连接。
    pub async fn start(&self, config: ReverseEndpointConfig) -> Result<u16, String> {
        if self.running() {
            return Err(format!("reverse endpoint for '{}' is already running", config.slave_id));
        }
        if config.slave_id.is_empty() {
            return Err("reverse endpoint needs a slave id".to_string());
        }
        let (host, port) = config.listen_addr()?;
        let acceptor = if config.tls {
            Some(build_tls_acceptor(&config)?)
        } else {
            None
        };
        let listener = TcpListener::bind((host.as_str(), port))
            .await
            .map_err(|error| format!("reverse endpoint cannot listen on {}: {error}", config.listen))?;
        let bound = listener
            .local_addr()
            .map_err(|error| format!("reverse endpoint cannot read its port: {error}"))?
            .port();

        let created = self.pool.register(&config.slave_id);
        self.pool.set_initial_budget(&config.slave_id, config.pool);

        let (close_tx, mut close_rx) = watch::channel(false);
        let control_links: ControlLinks = Arc::new(Mutex::new(Vec::new()));
        let closing = Arc::new(AtomicBool::new(false));
        let ctx = ConnContext {
            config: config.clone(),
            pool: Arc::clone(&self.pool),
            control_links: Arc::clone(&control_links),
            closing: Arc::clone(&closing),
        };
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = close_rx.changed() => break,
                    accepted = listener.accept() => {
                        let Ok((tcp, peer)) = accepted else { continue };
                        let ctx = ctx.clone();
                        let acceptor = acceptor.clone();
                        tokio::spawn(async move {
                            match acceptor {
                                Some(acceptor) => match acceptor.accept(tcp).await {
                                    Ok(stream) => serve_stream(stream, peer, ctx).await,
                                    Err(error) => tracing::debug!(%error, "反向端点：TLS 握手失败"),
                                },
                                None => serve_stream(tcp, peer, ctx).await,
                            }
                        });
                    }
                }
            }
        });

        {
            let mut inner = self.lock();
            inner.config = Some(config.clone());
            inner.bound_port = Some(bound);
            inner.closing = closing;
            inner.accept_task = Some(task);
            inner.close_tx = Some(close_tx);
            inner.control_links = control_links;
        }
        if created {
            tracing::debug!(backend = %config.slave_id, "反向端点已注册到连接池");
        }
        let scheme = if config.tls { "wss" } else { "ws" };
        tracing::info!(
            backend = %config.slave_id,
            address = %format!("{scheme}://{host}:{bound}"),
            "反向端点已开始监听"
        );
        if !config.tls && !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
            tracing::warn!(
                backend = %config.slave_id,
                "反向端点监听在非回环地址且未启用 TLS；端口暴露到公网时请用 reverseTLS 配好证书"
            );
        }
        Ok(bound)
    }

    /// 对应 `stop`：先停监听，再拆掉所有连接。
    ///
    /// 顺序是正确性要求：先关会话会让后端立刻重拨，而重拨落到还开着的监听器上
    /// 会被接受然后卡在握手读里；先关监听器能把重拨变成「连接被拒绝」。
    pub async fn stop(&self) {
        let (config, task, close_tx, control_links) = {
            let mut inner = self.lock();
            let config = inner.config.take();
            inner.closing.store(true, Ordering::SeqCst);
            inner.bound_port = None;
            (
                config,
                inner.accept_task.take(),
                inner.close_tx.take(),
                std::mem::take(&mut *inner.control_links.lock().unwrap_or_else(|p| p.into_inner())),
            )
        };
        if let Some(tx) = close_tx {
            let _ = tx.send(true);
        }
        if let Some(task) = task {
            task.abort();
        }
        for link in control_links {
            link.close(CloseCode::Normal).await;
        }
        if let Some(config) = config {
            self.pool.drop_slave(&config.slave_id).await;
        }
    }
}

#[derive(Clone)]
struct ConnContext {
    config: ReverseEndpointConfig,
    pool: Arc<ReversePool>,
    control_links: ControlLinks,
    closing: Arc<AtomicBool>,
}

async fn serve_stream<S>(stream: S, peer: std::net::SocketAddr, ctx: ConnContext)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    match tokio_tungstenite::accept_async(stream).await {
        Ok(ws) => serve_ws(ws, peer, ctx).await,
        Err(error) => tracing::debug!(%error, "反向端点：WebSocket 升级失败"),
    }
}

async fn serve_ws<S>(mut ws: WebSocketStream<S>, peer: std::net::SocketAddr, ctx: ConnContext)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if ctx.closing.load(Ordering::SeqCst) {
        // 监听器正在收尾：在升级后立刻拒绝，让后端退避而不是卡在握手读里
        let _ = ws.close(Some(close_frame(BUSY_CLOSE))).await;
        return;
    }
    let handshake = ReverseHandshake::new(ctx.config.clone());
    let hello = match read_hello(&mut ws).await {
        Ok(hello) => hello,
        Err(ReverseDecodeError::Silent(reason)) => {
            tracing::debug!(reason, "反向端点：静默拒绝握手");
            let _ = ws.close(None).await;
            return;
        }
        Err(ReverseDecodeError::Rejected(reason)) => {
            tracing::warn!(backend = %ctx.config.slave_id, %peer, reason, "反向端点：拒绝握手");
            reject(&mut ws, &reason).await;
            return;
        }
    };
    if let Err(rejection) = handshake.verify(&hello) {
        let reason = rejection.to_string();
        match rejection {
            ReverseDecodeError::Silent(_) => {
                let _ = ws.close(None).await;
            }
            ReverseDecodeError::Rejected(_) => {
                tracing::warn!(backend = %ctx.config.slave_id, %peer, reason, "反向端点：拒绝握手");
                reject(&mut ws, &reason).await;
            }
        }
        return;
    }

    if hello.is_control() {
        serve_control(ws, hello, handshake, ctx).await;
        return;
    }

    if !ctx.pool.registered(&ctx.config.slave_id) {
        tracing::warn!(
            backend = %ctx.config.slave_id,
            "反向端点：丢弃一条连接，该后端的监听器正在关闭"
        );
        let _ = ws.close(Some(close_frame(BUSY_CLOSE))).await;
        return;
    }
    let reclaimed = ctx.pool.purge_dead(&ctx.config.slave_id);
    if reclaimed > 0 {
        tracing::info!(
            backend = %ctx.config.slave_id,
            count = reclaimed,
            "反向端点：清理了已死的池连接"
        );
    }
    if !ctx.pool.can_accept(&ctx.config.slave_id) {
        tracing::warn!(
            backend = %ctx.config.slave_id,
            pooled = ctx.pool.connected_count(&ctx.config.slave_id),
            total = ctx.pool.pooled_count(),
            "反向端点：该后端连接已满，拒绝新的一条"
        );
        reject(&mut ws, "too many reverse connections for this backend").await;
        return;
    }

    let id = session_id("");
    let ack = handshake.ack(&hello, &id);
    if ws.send(Message::text(ack.to_json())).await.is_err() {
        return;
    }
    let heartbeat = Duration::from_secs_f64(DEFAULT_REVERSE_HEARTBEAT_SECS as f64);
    let read_window = heartbeat
        .mul_f64(READ_WINDOW_FACTOR)
        .max(Duration::from_secs_f64(MIN_READ_WINDOW));
    let ping_interval = heartbeat.max(Duration::from_secs_f64(MIN_PING_INTERVAL));
    let (conn, frames) = spawn_conn(ws, read_window, Some(ping_interval));
    let session = Arc::new(ReverseSession {
        id,
        slave_id: ctx.config.slave_id.clone(),
        arrival: AtomicI64::new(0),
        released: AtomicBool::new(false),
        conn,
        frames: tokio::sync::Mutex::new(frames),
    });
    if !ctx.pool.put(&ctx.config.slave_id, Arc::clone(&session)) {
        tracing::warn!(backend = %ctx.config.slave_id, "反向端点：连接放不进池，丢弃");
        session.close(BUSY_CLOSE).await;
        return;
    }
    tracing::info!(
        backend = %ctx.config.slave_id,
        %peer,
        pooled = ctx.pool.connected_count(&ctx.config.slave_id),
        "反向端点：后端已连接"
    );
    session.wait_closed().await;
    session.close(CloseCode::Normal).await;
    ctx.pool.discard(&ctx.config.slave_id, &session);
}

fn close_frame(code: CloseCode) -> CloseFrame {
    CloseFrame {
        code,
        reason: "".into(),
    }
}

/// 对应 `_reject`：先告诉对端原因，再关闭（关闭才是关键）。
async fn reject<S>(ws: &mut WebSocketStream<S>, reason: &str)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = ws.send(Message::text(ReverseHandshake::error(reason).to_json())).await;
    let _ = ws.close(Some(close_frame(CloseCode::Normal))).await;
}

/// 对应 `_read_hello`：10 秒内必须收到合法 hello。
async fn read_hello<S>(ws: &mut WebSocketStream<S>) -> Result<ReverseHello, ReverseDecodeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = std::time::Instant::now() + HELLO_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(ReverseDecodeError::Silent(
                "no reverse hello within the handshake timeout".to_string(),
            ));
        }
        let message = match tokio::time::timeout(remaining, ws.next()).await {
            Err(_) => {
                return Err(ReverseDecodeError::Silent(
                    "no reverse hello within the handshake timeout".to_string(),
                ));
            }
            Ok(None) => {
                return Err(ReverseDecodeError::Silent(
                    "connection closed before the reverse hello".to_string(),
                ));
            }
            Ok(Some(Err(error))) => {
                return Err(ReverseDecodeError::Silent(format!("reverse handshake failed: {error}")));
            }
            Ok(Some(Ok(message))) => message,
        };
        match message {
            Message::Text(text) => {
                let raw: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|error| ReverseDecodeError::Silent(format!("reverse hello is not JSON: {error}")))?;
                return match ReverseFrame::decode(&raw) {
                    Ok(ReverseFrame::Hello(hello)) => Ok(hello),
                    Ok(_) => Err(ReverseDecodeError::Rejected(
                        "invalid reverse hello, expected Type 'hello'".to_string(),
                    )),
                    Err(error) => Err(error),
                };
            }
            Message::Ping(data) => {
                // 握手期也要回 pong（拆分后的自动 pong 还没生效）
                let _ = ws.send(Message::Pong(data)).await;
            }
            Message::Pong(_) => {}
            Message::Close(_) => {
                return Err(ReverseDecodeError::Silent(
                    "connection closed before the reverse hello".to_string(),
                ));
            }
            _ => {
                return Err(ReverseDecodeError::Silent(
                    "reverse handshake opened with a non-text frame".to_string(),
                ));
            }
        }
    }
}

/// 对应 `_serve_control`：控制链不承载任务，只收发 scale 帧。
async fn serve_control<S>(
    mut ws: WebSocketStream<S>,
    hello: ReverseHello,
    handshake: ReverseHandshake,
    ctx: ConnContext,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let id = session_id("ctl-");
    let ack = handshake.ack(&hello, &id);
    if ws.send(Message::text(ack.to_json())).await.is_err() {
        return;
    }
    tracing::info!(backend = %ctx.config.slave_id, "反向端点：后端控制链已连接");

    // 控制链由后端 ping 我们，本侧不发心跳
    let (conn, mut frames) = spawn_conn(ws, CONTROL_READ_WINDOW, None);
    let conn = Arc::new(conn);
    if let Ok(mut links) = ctx.control_links.lock() {
        links.push(Arc::clone(&conn));
    }
    let (replies_tx, mut replies) = mpsc::channel::<ReverseScaleAck>(RECEIVE_FRAME_LIMIT);

    // 读：把 scale 应答解码后送进队列
    let reader = {
        let backend = ctx.config.slave_id.clone();
        let conn = Arc::clone(&conn);
        tokio::spawn(async move {
            while let Some(frame) = frames.recv().await.map(BufferedFrame::into_frame) {
                let SessionFrame::Text(text) = frame else {
                    if matches!(frame, SessionFrame::Closed) {
                        break;
                    }
                    continue;
                };
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(raw) => match ReverseFrame::decode_reply(&raw) {
                        Ok(reply) => {
                            if replies_tx.try_send(reply).is_err() {
                                conn.state.mark_dead();
                                break;
                            }
                        }
                        Err(error) => {
                            tracing::warn!(backend = %backend, %error, "反向端点：控制链收到坏应答");
                        }
                    },
                    Err(error) => {
                        tracing::warn!(backend = %backend, %error, "反向端点：控制链收到非 JSON 帧");
                    }
                }
            }
            // 让 scale 循环知道控制链没了
            drop(replies_tx);
        })
    };

    // 写 + scale：按需求调整池大小
    let scaler = {
        let conn = Arc::clone(&conn);
        let pool = Arc::clone(&ctx.pool);
        let config = ctx.config.clone();
        tokio::spawn(async move {
            let mut seq: i64 = 0;
            let mut held_since = std::time::Instant::now();
            loop {
                let need = pool.demand_of(&config.slave_id);
                let applied = pool.budget_of(&config.slave_id);
                let now = std::time::Instant::now();
                if need >= applied {
                    held_since = now;
                }
                let mut target = applied;
                if need > applied {
                    // 有任务在等：立刻扩
                    target = normalize_pool(Some(need));
                } else if now.duration_since(held_since) >= SHRINK_HOLD {
                    target = normalize_pool(Some(need));
                }
                if target != applied && push_scale(&conn, &pool, &config, target, seq, &mut replies).await {
                    seq += 1;
                }
                tokio::time::sleep(SCALE_INTERVAL).await;
            }
        })
    };

    conn.wait_closed().await;
    reader.abort();
    scaler.abort();
    if let Ok(mut links) = ctx.control_links.lock() {
        links.retain(|link| !Arc::ptr_eq(link, &conn));
    }
    tracing::info!(backend = %ctx.config.slave_id, "反向端点：后端控制链已断开");
}

/// 下发一次池大小并等应答；只有后端确认后才改预算。
///
/// 乐观地先改预算会让 `_scale_loop` 把自己猜的值读成「已生效」，从而认为无事可做
/// 再也不重发 —— 一次丢失的扩池帧就会让池长期低于需求。
async fn push_scale(
    conn: &Arc<WsConn>,
    pool: &Arc<ReversePool>,
    config: &ReverseEndpointConfig,
    target: i64,
    seq: i64,
    replies: &mut mpsc::Receiver<ReverseScaleAck>,
) -> bool {
    let previous = pool.budget_of(&config.slave_id);
    let growing = target > previous;
    if !conn.send_text(
        ReverseScale {
            Pool: target,
            Seq: seq,
            ..Default::default()
        }
        .to_json(),
    ) {
        return false;
    }
    let deadline = std::time::Instant::now() + SCALE_ACK_TIMEOUT;
    let reply = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            tracing::warn!(backend = %config.slave_id, seq, "反向端点：后端没有在超时内确认池大小");
            break None;
        }
        match tokio::time::timeout(remaining, replies.recv()).await {
            Err(_) => break None,
            Ok(None) => {
                tracing::warn!(backend = %config.slave_id, "反向端点：等待 scale 应答时控制链断开");
                break None;
            }
            Ok(Some(reply)) if reply.Seq == seq => break Some(reply),
            Ok(Some(reply)) => {
                tracing::warn!(
                    backend = %config.slave_id,
                    stale_seq = reply.Seq,
                    waiting = seq,
                    "反向端点：跳过过期的 scale 应答"
                );
            }
        }
    };
    let Some(reply) = reply else {
        // 预算不动，下一轮重试
        return false;
    };
    if !reply.Error.is_empty() {
        tracing::warn!(backend = %config.slave_id, target, error = %reply.Error, "反向端点：后端拒绝池大小");
        return false;
    }
    pool.set_budget(&config.slave_id, reply.Pool);
    tracing::info!(
        backend = %config.slave_id,
        pool = reply.Pool,
        requested = target,
        seq,
        "反向端点：池大小已生效"
    );
    if !growing {
        reclaim_idle(pool, &config.slave_id, reply.Pool.max(0) as usize).await;
    }
    true
}

/// 缩容后把多出来的空闲连接关掉（用 TRY_AGAIN_LATER 让后端退避）。
async fn reclaim_idle(pool: &Arc<ReversePool>, slave_id: &str, target: usize) {
    for _ in 0..RECLAIM_ATTEMPTS {
        let connected = pool.connected_count(slave_id);
        if connected <= target {
            return;
        }
        let reclaimed = pool.take_newest_idle(slave_id, connected - target);
        if reclaimed.is_empty() {
            return;
        }
        for session in reclaimed {
            session.close(BUSY_CLOSE).await;
        }
        // 后端会把「它没标记退役」的连接重拨回来，给一点时间再判断还剩几条
        tokio::time::sleep(RECLAIM_GRACE).await;
    }
    let connected = pool.connected_count(slave_id);
    if connected > target {
        tracing::warn!(
            backend = %slave_id,
            excess = connected - target,
            target,
            "反向端点：后端仍持有超出目标的连接，留到下一轮处理"
        );
    }
}

fn build_tls_acceptor(config: &ReverseEndpointConfig) -> Result<tokio_rustls::TlsAcceptor, String> {
    if config.cert_file.is_empty() {
        return Err("reverseTLS 需要 reverseCertFile".to_string());
    }
    let cert_path = MiaoSpeedTlsConfig::resolve_file(&config.cert_file, "reverseCertFile", true)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "reverseTLS 需要 reverseCertFile".to_string())?;
    let key_path = MiaoSpeedTlsConfig::resolve_file(&config.key_file, "reverseKeyFile", false)
        .map_err(|error| error.to_string())?;
    let certs = load_pem_certs(&cert_path)?;
    let key = match key_path {
        Some(path) => load_pem_key(&path)?,
        // 原版允许私钥内嵌在证书文件里
        None => load_pem_key(&cert_path)?,
    };
    let server = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| format!("reverse TLS 配置失败: {error}"))?;
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(server)))
}

fn load_pem_certs(path: &std::path::Path) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>, String> {
    let data = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut reader = std::io::BufReader::new(data.as_slice());
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if certs.is_empty() {
        return Err(format!("{}: no certificate found in PEM", path.display()));
    }
    Ok(certs)
}

fn load_pem_key(path: &std::path::Path) -> Result<rustls::pki_types::PrivateKeyDer<'static>, String> {
    let data = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut reader = std::io::BufReader::new(data.as_slice());
    rustls_pemfile::private_key(&mut reader)
        .map_err(|error| format!("{}: {error}", path.display()))?
        .ok_or_else(|| format!("{}: no private key found in PEM", path.display()))
}

// ---------------------------------------------------------------------------
// 全局池 / 端点编排
// ---------------------------------------------------------------------------

/// 对应 Python 模块级单例 `reverse_pool`。
pub fn global_pool() -> &'static Arc<ReversePool> {
    static POOL: OnceLock<Arc<ReversePool>> = OnceLock::new();
    POOL.get_or_init(|| Arc::new(ReversePool::new(DEFAULT_REVERSE_POOL, None)))
}

/// 对应 `_collect_reverse_configs`：逐后端校验，一个后端的配置错误不影响其它后端。
///
/// 返回 `(可用配置, 每个问题一条消息, 有问题的 slave id)`。`rejected` 让调用方
/// 能区分「后端被删了」（要停监听）与「后端现在配错了」（先留着别停）。
pub fn collect_reverse_configs(
    slaves: &[MiaoSpeedSlave],
) -> (Vec<ReverseEndpointConfig>, Vec<String>, HashSet<String>) {
    let mut configs = Vec::new();
    let mut problems = Vec::new();
    let mut rejected: HashSet<String> = HashSet::new();
    let mut seen_keys: HashMap<String, String> = HashMap::new();
    let mut seen_listens: HashMap<(String, u16), String> = HashMap::new();

    for slave in slaves {
        if !slave.is_reverse() {
            continue;
        }
        let label = if let Some(id) = slave.id.clone().filter(|id| !id.is_empty()) {
            id
        } else if !slave.comment.is_empty() {
            slave.comment.clone()
        } else {
            "<unnamed>".to_string()
        };
        let config = ReverseEndpointConfig::from_slave(slave);
        let mut issues: Vec<String> = Vec::new();
        if config.slave_id.is_empty() {
            issues.push(format!("{label}: reverse 需要 id 或 comment 作为后端标识"));
        } else if let Some(previous) = seen_keys.get(&config.slave_id) {
            issues.push(format!(
                "{label}: 后端标识 '{}' 与 '{previous}' 重复，无法区分连接",
                config.slave_id
            ));
        }
        if config.token.is_empty() {
            issues.push(format!(
                "{label}: reverse 需要 token，后端 -connect 会用同一个 token 签名"
            ));
        }
        let mut listen_key = None;
        match config.listen_addr() {
            Err(error) => issues.push(format!("{label}: reverseListen 无法解析 ({}): {error}", config.listen)),
            Ok((host, port)) => {
                if port != 0 {
                    let key = (host, port);
                    if let Some(previous) = seen_listens.get(&key) {
                        issues.push(format!(
                            "{label}: 监听地址 {} 与 '{previous}' 冲突（每个反向后端需要独立端口，不填 reverseListen 时默认 {DEFAULT_REVERSE_LISTEN}）",
                            config.listen
                        ));
                    } else {
                        listen_key = Some(key);
                    }
                }
            }
        }
        if config.tls {
            if config.cert_file.is_empty() {
                issues.push(format!("{label}: reverseTLS=true 需要 reverseCertFile"));
            }
            for (field, path) in [
                ("reverseCertFile", &config.cert_file),
                ("reverseKeyFile", &config.key_file),
            ] {
                if path.is_empty() {
                    continue;
                }
                if let Err(error) = MiaoSpeedTlsConfig::resolve_file(path, field, true) {
                    issues.push(format!("{label}: {error}"));
                }
            }
        }
        if !issues.is_empty() {
            problems.extend(issues);
            if !config.slave_id.is_empty() {
                rejected.insert(config.slave_id);
            }
            continue;
        }
        seen_keys
            .entry(config.slave_id.clone())
            .or_insert_with(|| label.clone());
        if let Some(key) = listen_key {
            seen_listens.insert(key, label);
        }
        configs.push(config);
    }
    (configs, problems, rejected)
}

/// 从配置里取出所有 miaospeed 后端（`slaveConfig.slaves` 的原始条目 → 结构体）。
pub fn miaospeed_slaves_from_config(config: &crate::config::model::KoiConfig) -> Vec<MiaoSpeedSlave> {
    config
        .slaveConfig
        .parsed_slaves()
        .into_iter()
        .filter_map(|slave| match slave {
            crate::config::model::ParsedSlave::MiaoSpeed(slave) => Some(*slave),
            _ => None,
        })
        .collect()
}

/// 对应 `reconcile_reverse_endpoints` + `shutdown_reverse_endpoints`：
/// 让运行中的监听器跟着配置走。
#[derive(Debug, Default)]
pub struct ReverseSupervisor {
    endpoints: Mutex<Vec<Arc<ReverseEndpoint>>>,
    lock: tokio::sync::Mutex<()>,
}

impl ReverseSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    fn endpoints_lock(&self) -> std::sync::MutexGuard<'_, Vec<Arc<ReverseEndpoint>>> {
        self.endpoints.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn endpoints(&self) -> Vec<Arc<ReverseEndpoint>> {
        self.endpoints_lock().clone()
    }

    /// 把监听器对齐到 `slaves`；返回每个「服务不了的后端」一条消息。
    pub async fn refresh(&self, slaves: &[MiaoSpeedSlave]) -> Vec<String> {
        let _guard = self.lock.lock().await;
        let (configs, problems, rejected) = collect_reverse_configs(slaves);
        let mut desired: HashMap<String, ReverseEndpointConfig> = configs
            .into_iter()
            .map(|config| (config.slave_id.clone(), config))
            .collect();
        let mut kept: Vec<Arc<ReverseEndpoint>> = Vec::new();

        for endpoint in self.endpoints() {
            let key = endpoint.key();
            match desired.get(&key) {
                Some(config) => {
                    let unchanged = endpoint
                        .config()
                        .is_some_and(|current| current.fingerprint() == config.fingerprint());
                    if endpoint.running() && unchanged {
                        kept.push(Arc::clone(&endpoint));
                        desired.remove(&key);
                        continue;
                    }
                }
                // 配置坏了：先别停，等负责人改回来
                None if rejected.contains(&key) => {
                    kept.push(Arc::clone(&endpoint));
                    continue;
                }
                None => {}
            }
            endpoint.stop().await;
        }

        let mut errors: Vec<String> = Vec::new();
        for config in desired.into_values() {
            let endpoint = Arc::new(ReverseEndpoint::new(Arc::clone(global_pool())));
            match endpoint.start(config.clone()).await {
                Ok(_) => kept.push(endpoint),
                Err(error) => {
                    errors.push(format!("backend '{}': {error}", config.slave_id));
                    endpoint.stop().await;
                }
            }
        }
        *self.endpoints_lock() = kept;
        let mut messages = problems;
        messages.extend(errors);
        messages
    }

    /// 从完整配置刷新（`app` 启动与 reload 钩子用）。
    pub async fn refresh_from_config(&self, config: &crate::config::model::KoiConfig) -> Vec<String> {
        self.refresh(&miaospeed_slaves_from_config(config)).await
    }

    pub async fn shutdown(&self) {
        let _guard = self.lock.lock().await;
        let endpoints = std::mem::take(&mut *self.endpoints_lock());
        for endpoint in endpoints {
            endpoint.stop().await;
        }
        global_pool().shutdown().await;
    }
}

/// 进程级 supervisor（对应原版 `Init.reverse_endpoints`）。
pub fn global_supervisor() -> &'static Arc<ReverseSupervisor> {
    static SUPERVISOR: OnceLock<Arc<ReverseSupervisor>> = OnceLock::new();
    SUPERVISOR.get_or_init(|| Arc::new(ReverseSupervisor::new()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn reverse_connection_stops_when_receive_buffer_fills() {
        use tokio_tungstenite::tungstenite::protocol::Role;

        for (size, count) in [(1, RECEIVE_FRAME_LIMIT + 1), (RECEIVE_BYTE_LIMIT / 2 + 1, 2)] {
            let (local, peer) = tokio::io::duplex(128 * 1024);
            let socket = WebSocketStream::from_raw_socket(local, Role::Server, None).await;
            let mut peer = WebSocketStream::from_raw_socket(peer, Role::Client, None).await;
            let (conn, mut frames) = spawn_conn(socket, Duration::from_secs(5), None);
            let sending = tokio::spawn(async move {
                for _ in 0..count {
                    peer.send(Message::text("a".repeat(size))).await.unwrap();
                }
            });
            tokio::time::timeout(Duration::from_secs(5), conn.wait_closed())
                .await
                .unwrap();
            assert!(conn.state.overflowed.load(Ordering::Acquire));
            assert!(frames.len() <= RECEIVE_FRAME_LIMIT);
            let mut bytes = 0;
            while let Ok(frame) = frames.try_recv() {
                bytes += frame.bytes;
            }
            assert!(bytes <= RECEIVE_BYTE_LIMIT);
            sending.await.unwrap();
        }
    }

    fn hello(nonce: &str, timestamp: i64, token: &str) -> ReverseHello {
        let signer = ReverseSigner::new(token, super::super::signature::DEFAULT_BUILD_TOKEN);
        ReverseHello {
            Type: values::TYPE_HELLO.to_string(),
            Protocol: values::PROTOCOL_V1.to_string(),
            Version: "4.7.4".to_string(),
            Nonce: nonce.to_string(),
            Timestamp: serde_json::Value::from(timestamp),
            Sign: signer.hello(nonce, &timestamp.to_string()),
            Role: values::ROLE_SESSION.to_string(),
        }
    }

    fn config(pool: i64) -> ReverseEndpointConfig {
        ReverseEndpointConfig {
            slave_id: "backend-a".to_string(),
            token: "token-1".to_string(),
            buildtoken: super::super::signature::DEFAULT_BUILD_TOKEN.to_string(),
            listen: "127.0.0.1:0".to_string(),
            tls: false,
            cert_file: String::new(),
            key_file: String::new(),
            pool,
        }
    }

    #[test]
    fn normalize_pool_clamps_like_python() {
        assert_eq!(normalize_pool(None), 1);
        assert_eq!(normalize_pool(Some(0)), 1);
        assert_eq!(normalize_pool(Some(-5)), 1);
        assert_eq!(normalize_pool(Some(7)), 7);
        assert_eq!(normalize_pool(Some(99)), 16);
    }

    #[test]
    fn split_listen_tolerates_shorthands() {
        assert_eq!(split_listen("127.0.0.1:8766").unwrap(), ("127.0.0.1".to_string(), 8766));
        assert_eq!(split_listen(":9000").unwrap(), ("127.0.0.1".to_string(), 9000));
        assert_eq!(split_listen("9001").unwrap(), ("127.0.0.1".to_string(), 9001));
        assert_eq!(split_listen("").unwrap(), ("127.0.0.1".to_string(), 8766));
        assert!(split_listen("http://x:1").is_err());
        assert!(split_listen("no-port").is_err());
    }

    #[test]
    fn handshake_accepts_a_signed_hello() {
        let handshake = ReverseHandshake::new(config(1));
        let frame = hello(&format!("nonce-{}", now_secs()), now_secs() as i64, "token-1");
        assert!(handshake.verify(&frame).is_ok());
        let ack = handshake.ack(&frame, "sess-1");
        assert_eq!(ack.Type, values::TYPE_ACK);
        assert_eq!(ack.Protocol, values::PROTOCOL_V1);
        assert_eq!(ack.Name, REVERSE_APP_NAME);
        assert_eq!(ack.SessionID, "sess-1");
        assert_eq!(ack.Pool, 1);
        assert!(ack.Control);
        let signer = ReverseSigner::new("token-1", super::super::signature::DEFAULT_BUILD_TOKEN);
        assert_eq!(ack.Sign, signer.ack(&frame.Sign));
    }

    #[test]
    fn handshake_rejects_bad_signature_and_replays() {
        let handshake = ReverseHandshake::new(config(1));
        let mut wrong = hello(&format!("bad-{}", now_secs()), now_secs() as i64, "other-token");
        wrong.Sign = "deadbeef".to_string();
        match handshake.verify(&wrong) {
            Err(ReverseDecodeError::Rejected(reason)) => assert_eq!(reason, SIGN_MISMATCH),
            other => panic!("期望拒绝，实际 {other:?}"),
        }

        let nonce = format!("replay-{}", now_secs());
        let frame = hello(&nonce, now_secs() as i64, "token-1");
        assert!(handshake.verify(&frame).is_ok());
        match handshake.verify(&frame) {
            Err(ReverseDecodeError::Rejected(reason)) => assert_eq!(reason, "replayed reverse hello"),
            other => panic!("期望重放被拒绝，实际 {other:?}"),
        }
    }

    #[test]
    fn handshake_rejects_wrong_protocol_and_clock() {
        let handshake = ReverseHandshake::new(config(1));
        let mut frame = hello(&format!("proto-{}", now_secs()), now_secs() as i64, "token-1");
        frame.Protocol = "msr-v2".to_string();
        assert!(handshake.verify(&frame).is_err());

        let skewed = now_secs() as i64 - 7200;
        let frame = hello(&format!("skew-{}", now_secs()), skewed, "token-1");
        match handshake.verify(&frame) {
            Err(ReverseDecodeError::Rejected(reason)) => assert!(reason.contains("clock"), "{reason}"),
            other => panic!("期望时钟窗口拒绝，实际 {other:?}"),
        }
    }

    #[test]
    fn nonce_cache_rejects_replays_and_is_bounded() {
        let mut cache = NonceCache::new(Duration::from_secs(60), 2);
        assert!(!cache.seen_before("a"));
        assert!(cache.seen_before("a"));
        assert!(!cache.seen_before("b"));
        assert!(!cache.seen_before("c"));
        assert!(cache.seen.len() <= 2);
    }

    #[test]
    fn pool_budget_is_per_backend() {
        let pool = ReversePool::new(1, None);
        pool.register("a");
        pool.register("b");
        pool.set_initial_budget("a", 2);
        assert_eq!(pool.budget_of("a"), 2);
        assert_eq!(pool.budget_of("b"), 1);
        assert_eq!(pool.max_total(), 3);
    }

    #[test]
    fn pool_counts_demand_from_borrowed_and_waiting() {
        let pool = ReversePool::new(1, None);
        pool.register("a");
        pool.note_borrowed("a", 1);
        pool.note_waiting("a", 2);
        assert_eq!(pool.demand_of("a"), 3);
        pool.note_borrowed("a", -1);
        pool.note_waiting("a", -5);
        assert_eq!(pool.demand_of("a"), 0, "计数不允许为负");
    }

    #[test]
    fn unregister_forgets_the_backend() {
        let pool = ReversePool::new(1, None);
        pool.register("a");
        assert!(pool.registered("a"));
        pool.unregister("a");
        assert!(!pool.registered("a"));
        assert_eq!(pool.budget_of("a"), 1);
    }
}
