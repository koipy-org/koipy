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
use crate::command::ChatKind;

/// 邀请来源会话坐标（源群消息 + 话题 + 公开用户名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteOrigin {
    pub chat_id: i64,
    /// 任务目标消息（原版 `target = reply_to_message or message`）。
    pub message_id: i32,
    /// 原始指令消息（选择器缓存键）。
    pub command_message_id: i32,
    pub chat_kind: ChatKind,
    pub chat_username: Option<String>,
    pub topic_id: Option<i32>,
}

impl InviteOrigin {
    pub fn new(
        chat_id: i64,
        message_id: i32,
        command_message_id: i32,
        chat_kind: ChatKind,
        chat_username: Option<String>,
        topic_id: Option<i32>,
    ) -> Self {
        Self {
            chat_id,
            message_id,
            command_message_id,
            chat_kind,
            chat_username,
            topic_id,
        }
    }

    /// 从消息句柄合成坐标（旧会话缺 origin 时的兜底）。
    pub fn from_handle(handle: MessageHandle) -> Self {
        Self::new(
            handle.chat_id,
            handle.message_id,
            handle.message_id,
            crate::telegram::chat_kind_of(handle.chat_id),
            None,
            None,
        )
    }

    /// 超级群内部 ID（Python `get_channel_id`）。
    pub fn internal_channel_id(&self) -> Option<i64> {
        if self.chat_kind != ChatKind::Channel || !(-2_000_000_000_000..=-1_000_000_000_000).contains(&self.chat_id) {
            return None;
        }
        Some(-1_000_000_000_000 - self.chat_id)
    }

    /// 对应 pyrogram `Message.link`；私聊 / 无用户名的普通群返回 `None`。
    pub fn message_link(&self) -> Option<String> {
        if self.chat_kind == ChatKind::Private {
            return None;
        }
        let topic = self.topic_id.map(|id| format!("/{id}")).unwrap_or_default();
        let suffix = format!("{topic}/{}", self.message_id);
        if let Some(username) = self
            .chat_username
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(format!("https://t.me/{username}{suffix}"));
        }
        self.internal_channel_id()
            .map(|id| format!("https://t.me/c/{id}{suffix}"))
    }

    /// 「返回原对话」按钮链接（原版：公开群用群用户名，否则用消息链接）。
    pub fn back_url(&self) -> Option<String> {
        if self.chat_kind == ChatKind::Private {
            return None;
        }
        // 话题要落到具体消息，避免只打开群组主视图。
        if self.topic_id.is_some() {
            return self.message_link();
        }
        if let Some(username) = self
            .chat_username
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(format!("https://t.me/{username}"));
        }
        self.message_link()
    }
}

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
    pub origin: Option<InviteOrigin>,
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
            origin: None,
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
        self.origin = None;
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

    /// 返回链接与 pyrogram `Message.link` 保持一致。
    #[test]
    fn invite_origin_links_match_pyrogram() {
        let private = InviteOrigin::new(42, 7, 8, ChatKind::Private, None, None);
        assert_eq!(private.message_link(), None);
        assert_eq!(private.back_url(), None);

        let public = InviteOrigin::new(
            -1_001_234_567_890,
            7,
            8,
            ChatKind::Channel,
            Some("demo".to_string()),
            None,
        );
        assert_eq!(public.message_link().as_deref(), Some("https://t.me/demo/7"));
        assert_eq!(public.back_url().as_deref(), Some("https://t.me/demo"));

        let private_super = InviteOrigin::new(-1_001_724_124_748, 55, 56, ChatKind::Channel, None, None);
        assert_eq!(
            private_super.message_link().as_deref(),
            Some("https://t.me/c/1724124748/55")
        );
        assert_eq!(private_super.back_url(), private_super.message_link());

        let topic = InviteOrigin::new(-1_001_724_124_748, 56, 57, ChatKind::Channel, None, Some(42));
        assert_eq!(topic.message_link().as_deref(), Some("https://t.me/c/1724124748/42/56"));

        let public_topic = InviteOrigin::new(
            -1_001_234_567_890,
            7,
            8,
            ChatKind::Channel,
            Some("demo".to_string()),
            Some(42),
        );
        assert_eq!(public_topic.back_url().as_deref(), Some("https://t.me/demo/42/7"));

        let basic = InviteOrigin::new(-1_234_567, 9, 10, ChatKind::Group, None, None);
        assert_eq!(basic.message_link(), None);
        assert_eq!(basic.back_url(), None);

        let public_basic = InviteOrigin::new(-1_234_567, 9, 10, ChatKind::Group, Some("basicpub".to_string()), None);
        assert_eq!(public_basic.message_link().as_deref(), Some("https://t.me/basicpub/9"));
        assert_eq!(public_basic.back_url().as_deref(), Some("https://t.me/basicpub"));
    }
}
