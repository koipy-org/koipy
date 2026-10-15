//! 邀请（invite）流程的会话与上下文缓存，对应 Python `bot/cache_invite.py`。
//!
//! 原版用 pyrogram 的 `Message` 对象做「被邀请人原消息 / bot 消息」的句柄；
//! Rust 侧统一用 [`MessageHandle`]（chat_id + message_id 的寻址句柄）替代 ——
//! 缓存的消费者只需要能定位到那条消息去编辑/删除，这与本仓库既有的
//! 「消息 = (chat_id, message_id)」表示一致（见 `miaospeed::progress`）。
//!
//! 身份语义：原版 `put_invite_session` / `pop_invite_session_if_current` 用
//! `is` 比较对象身份。Rust 侧会话以 `Arc<Mutex<InviteSession>>` 共享，用
//! `Arc::ptr_eq` 复刻「同一对象」的判定。

use std::sync::{Arc, Mutex};

use crate::cache::{MessageHandle, ProcessCaches};

/// 邀请等待队列里传递的输入，对应原版 `asyncio.Queue` 中的
/// `(data, include_text, exclude_text, raw)` 四元组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteInput {
    pub data: InvitePayload,
    pub include: String,
    pub exclude: String,
    pub raw: String,
}

/// 邀请输入的数据部分：上传的订阅文档，或从文本解析出的订阅 URL 列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvitePayload {
    /// 上传的订阅文档字节。
    Document(Vec<u8>),
    /// 文本中解析出的订阅 URL 列表。
    Urls(Vec<String>),
}

/// 邀请会话等待队列的发送端（原版 `session.queue`）。
pub type InviteQueueSender = tokio::sync::mpsc::UnboundedSender<InviteInput>;

/// 对应 Python `InviteSession`。
#[derive(Debug)]
pub struct InviteSession {
    pub user_id: String,
    pub invite_key: String,
    pub source_msg: Option<MessageHandle>,
    pub bot_msg: Option<MessageHandle>,
    pub success_msg: Option<MessageHandle>,
    pub queue: Option<InviteQueueSender>,
    pub state: String,
    /// 创建时刻（wall clock 秒，对应原版 `field(default_factory=time.time)`）。
    pub created_at: f64,
}

impl InviteSession {
    /// 新建会话，`state` 默认 `"pending"`。
    pub fn new(user_id: impl Into<String>, invite_key: impl Into<String>) -> Self {
        Self {
            user_id: user_id.into(),
            invite_key: invite_key.into(),
            source_msg: None,
            bot_msg: None,
            success_msg: None,
            queue: None,
            state: "pending".to_string(),
            created_at: wall_secs(),
        }
    }

    /// 对应 `cleanup`：清空全部消息句柄与队列，状态置为 `"closed"`。
    pub fn cleanup(&mut self) {
        self.source_msg = None;
        self.bot_msg = None;
        self.success_msg = None;
        self.queue = None;
        self.state = "closed".to_string();
    }
}

fn wall_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 对应 `cleanup_invite_caches`：清理三张邀请相关缓存，返回各自清理数量。
pub fn cleanup_invite_caches(caches: &ProcessCaches) -> (usize, usize, usize) {
    let invite = lock(&caches.invite).cleanup();
    let bot_message = lock(&caches.bot_message).cleanup();
    let session = lock(&caches.invite_session).cleanup();
    (invite, bot_message, session)
}

/// 对应 `put_invite_context`：统一写入 invite 关联上下文。
pub fn put_invite_context(
    caches: &ProcessCaches,
    cache_key: &str,
    invite_key: &str,
    source_msg: MessageHandle,
    bot_msg: MessageHandle,
) {
    lock(&caches.invite).insert(cache_key.to_string(), source_msg);
    lock(&caches.bot_message).insert(invite_key.to_string(), bot_msg);
}

/// 对应 `pop_invite_context`：统一弹出 invite 关联上下文。
pub fn pop_invite_context(
    caches: &ProcessCaches,
    cache_key: &str,
    invite_key: &str,
) -> (Option<MessageHandle>, Option<MessageHandle>) {
    let source = lock(&caches.invite).pop(&cache_key.to_string());
    let bot = lock(&caches.bot_message).pop(&invite_key.to_string());
    (source, bot)
}

/// 对应 `put_invite_session`：写入会话；若该用户已有**不同**的旧会话，先 `cleanup` 旧会话。
pub fn put_invite_session(
    caches: &ProcessCaches,
    user_id: &str,
    session: Arc<Mutex<InviteSession>>,
) -> Arc<Mutex<InviteSession>> {
    let mut cache = lock(&caches.invite_session);
    let old = cache.get(&user_id.to_string()).cloned();
    if let Some(old) = old
        && !Arc::ptr_eq(&old, &session)
    {
        old.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).cleanup();
    }
    cache.insert(user_id.to_string(), Arc::clone(&session));
    session
}

/// 对应 `get_invite_session`。
pub fn get_invite_session(caches: &ProcessCaches, user_id: &str) -> Option<Arc<Mutex<InviteSession>>> {
    lock(&caches.invite_session).get(&user_id.to_string()).cloned()
}

/// 对应 `pop_invite_session`：弹出会话（若存在）并 `cleanup`。
pub fn pop_invite_session(caches: &ProcessCaches, user_id: &str) -> Option<Arc<Mutex<InviteSession>>> {
    let session = lock(&caches.invite_session).pop(&user_id.to_string());
    if let Some(session) = &session {
        session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cleanup();
    }
    session
}

/// 对应 `pop_invite_session_if_current`：仅当缓存中当前会话**就是** `session` 时才弹出。
pub fn pop_invite_session_if_current(
    caches: &ProcessCaches,
    user_id: &str,
    session: &Arc<Mutex<InviteSession>>,
) -> Option<Arc<Mutex<InviteSession>>> {
    let current = lock(&caches.invite_session).get(&user_id.to_string()).cloned();
    match current {
        Some(current) if Arc::ptr_eq(&current, session) => pop_invite_session(caches, user_id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn handle(chat_id: i64, message_id: i32) -> MessageHandle {
        MessageHandle { chat_id, message_id }
    }

    #[test]
    fn invite_context_roundtrip() {
        let caches = ProcessCaches::new();
        put_invite_context(&caches, "cache-key", "invite-key", handle(1, 10), handle(2, 20));
        let (source, bot) = pop_invite_context(&caches, "cache-key", "invite-key");
        assert_eq!(source, Some(handle(1, 10)));
        assert_eq!(bot, Some(handle(2, 20)));
        // 再次弹出为空
        assert_eq!(pop_invite_context(&caches, "cache-key", "invite-key"), (None, None));
    }

    #[test]
    fn put_invite_session_cleans_previous_different_session() {
        let caches = ProcessCaches::new();
        let first = Arc::new(Mutex::new(InviteSession::new("u1", "k1")));
        {
            let mut guard = first.lock().unwrap();
            guard.source_msg = Some(handle(1, 1));
            guard.state = "waiting".to_string();
        }
        put_invite_session(&caches, "u1", Arc::clone(&first));

        let second = Arc::new(Mutex::new(InviteSession::new("u1", "k2")));
        put_invite_session(&caches, "u1", Arc::clone(&second));

        // 旧会话被 cleanup
        let old = first.lock().unwrap();
        assert_eq!(old.state, "closed");
        assert!(old.source_msg.is_none());
        // 新会话是当前会话
        assert!(Arc::ptr_eq(&get_invite_session(&caches, "u1").unwrap(), &second));
    }

    #[test]
    fn put_same_session_does_not_cleanup_itself() {
        let caches = ProcessCaches::new();
        let session = Arc::new(Mutex::new(InviteSession::new("u1", "k1")));
        session.lock().unwrap().state = "waiting".to_string();
        put_invite_session(&caches, "u1", Arc::clone(&session));
        put_invite_session(&caches, "u1", Arc::clone(&session));
        assert_eq!(session.lock().unwrap().state, "waiting", "同一对象不应被清理");
    }

    #[test]
    fn pop_invite_session_cleans_up() {
        let caches = ProcessCaches::new();
        let session = Arc::new(Mutex::new(InviteSession::new("u1", "k1")));
        put_invite_session(&caches, "u1", Arc::clone(&session));
        let popped = pop_invite_session(&caches, "u1");
        assert!(popped.is_some());
        assert_eq!(session.lock().unwrap().state, "closed");
        assert!(get_invite_session(&caches, "u1").is_none());
    }

    #[test]
    fn pop_if_current_only_pops_matching_identity() {
        let caches = ProcessCaches::new();
        let session = Arc::new(Mutex::new(InviteSession::new("u1", "k1")));
        put_invite_session(&caches, "u1", Arc::clone(&session));

        // 传入一个并非当前会话的句柄：不弹、不清理
        let other = Arc::new(Mutex::new(InviteSession::new("u1", "kx")));
        assert!(pop_invite_session_if_current(&caches, "u1", &other).is_none());
        assert_eq!(session.lock().unwrap().state, "pending");
        assert!(get_invite_session(&caches, "u1").is_some());

        // 传入当前会话：弹出并清理
        let popped = pop_invite_session_if_current(&caches, "u1", &session);
        assert!(popped.is_some());
        assert_eq!(session.lock().unwrap().state, "closed");
    }

    #[test]
    fn cleanup_invite_caches_reports_counts() {
        let caches = ProcessCaches::new();
        // 未过期时清理数为 0
        put_invite_context(&caches, "c", "i", handle(1, 1), handle(2, 2));
        put_invite_session(&caches, "u1", Arc::new(Mutex::new(InviteSession::new("u1", "k1"))));
        assert_eq!(cleanup_invite_caches(&caches), (0, 0, 0));
    }
}
