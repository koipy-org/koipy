//! Stores shared bot state and indexes active tasks by message.

use std::sync::{Arc, LazyLock, Mutex};

use koipy_core::types::cache::{
    CheckSlaveCache, LastUpdatedOrderedMap, TaskSession, TaskSessionRepository, TimedBoundedCache,
};

use crate::cache_invite::InviteSession;
use crate::miaospeed::task_types::TaskRequest;
use crate::query::SelectionCache;
use crate::queue::BoundedOrderedMap;

/// Maximum number of cached tasks.
pub const TASK_CACHE_MAX_SIZE: usize = 256;
/// Task cache lifetime in seconds.
pub const TASK_CACHE_TTL_SECONDS: u64 = 1800;

/// Identifies a Telegram message by chat and message ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageHandle {
    pub chat_id: i64,
    pub message_id: i32,
}

/// Shared task session stored without its concrete context type.
pub type DynTaskSession = Arc<dyn TaskSession>;

/// Cached selections for an inline keyboard.
type AcceptCache = LastUpdatedOrderedMap<String, SelectionCache>;
/// Cached requests for submitted tasks.
type SlaveReqCache = LastUpdatedOrderedMap<String, TaskRequest>;
/// Raw subscription content and its insertion time.
type SubCache = BoundedOrderedMap<String, (String, f64)>;
/// 邀请消息缓存（被邀请人原消息 / bot 消息）。
type InviteMsgCache = TimedBoundedCache<String, MessageHandle>;
/// 邀请会话缓存。
type InviteSessionCache = TimedBoundedCache<String, Arc<Mutex<InviteSession>>>;
/// 任务会话仓库（内含 `TASK_SESSION_CACHE` 与 `TASK_TARGET_CACHE`）。
pub type TaskSessionRepo = TaskSessionRepository<dyn TaskSession>;

/// Caches shared by all bot handlers in this process.
#[derive(Debug)]
pub struct ProcessCaches {
    /// Latest backend connectivity report.
    pub check_slave: Mutex<CheckSlaveCache>,
    /// Temporary selections for inline keyboards.
    pub accept: Mutex<AcceptCache>,
    /// Backend requests available for repeat tasks.
    pub slave_req: Mutex<SlaveReqCache>,
    /// Cached subscription bodies and timestamps.
    pub sub: Mutex<SubCache>,
    document_sub: Mutex<SubCache>,
    /// Document IDs for messages referenced by replies.
    pub reply_doc: Mutex<BoundedOrderedMap<String, i64>>,
    /// Original messages associated with invitations.
    pub invite: Mutex<InviteMsgCache>,
    /// Context associated with outgoing bot messages.
    pub bot_message: Mutex<InviteMsgCache>,
    /// Active invitation sessions.
    pub invite_session: Mutex<InviteSessionCache>,
    /// Active tasks indexed by their Telegram messages.
    pub task_session_repo: Mutex<TaskSessionRepo>,
}

impl ProcessCaches {
    pub fn new() -> Self {
        Self {
            check_slave: Mutex::new(CheckSlaveCache::new()),
            accept: Mutex::new(LastUpdatedOrderedMap::new(100)),
            slave_req: Mutex::new(LastUpdatedOrderedMap::new(100)),
            sub: Mutex::new(BoundedOrderedMap::new(100)),
            document_sub: Mutex::new(BoundedOrderedMap::new(100)),
            reply_doc: Mutex::new(BoundedOrderedMap::new(100)),
            invite: Mutex::new(TimedBoundedCache::new(TASK_CACHE_MAX_SIZE, TASK_CACHE_TTL_SECONDS)),
            bot_message: Mutex::new(TimedBoundedCache::new(TASK_CACHE_MAX_SIZE, TASK_CACHE_TTL_SECONDS)),
            invite_session: Mutex::new(TimedBoundedCache::new(TASK_CACHE_MAX_SIZE, TASK_CACHE_TTL_SECONDS)),
            task_session_repo: Mutex::new(TaskSessionRepository::new(TASK_CACHE_MAX_SIZE, TASK_CACHE_TTL_SECONDS)),
        }
    }
}

impl Default for ProcessCaches {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared caches for the running bot.
pub static PROCESS_CACHES: LazyLock<ProcessCaches> = LazyLock::new(ProcessCaches::new);

/// Identifies a task and its associated messages.
#[derive(Debug)]
pub struct TaskContext {
    task_id: String,
    target_key: Mutex<Option<String>>,
}

impl TaskContext {
    pub fn new(task_id: impl Into<String>, target_key: Option<String>) -> Self {
        Self {
            task_id: task_id.into(),
            target_key: Mutex::new(target_key),
        }
    }
}

impl TaskSession for TaskContext {
    fn task_id(&self) -> &str {
        &self.task_id
    }

    fn target_key(&self) -> Option<String> {
        self.target_key
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_target_key(&self, key: Option<String>) {
        *self.target_key.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = key;
    }
}

/// Unregisters the task session when dropped.
#[derive(Debug)]
pub struct TaskSessionGuard {
    task_id: String,
}

impl TaskSessionGuard {
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
}

impl Drop for TaskSessionGuard {
    fn drop(&mut self) {
        unregister_task_session(&self.task_id);
    }
}

/// Registers a task until the returned guard is dropped.
pub fn register_task_session(task_id: &str, chat_id: i64, message_id: i64) -> TaskSessionGuard {
    let target_key = TaskSessionRepo::chat_key(chat_id, message_id);
    let context: Arc<dyn TaskSession> = Arc::new(TaskContext::new(task_id, Some(target_key)));
    let mut repo = PROCESS_CACHES
        .task_session_repo
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    repo.register(context);
    TaskSessionGuard {
        task_id: task_id.to_string(),
    }
}

/// Removes a finished task from the session index.
pub fn unregister_task_session(task_id: &str) {
    let mut repo = PROCESS_CACHES
        .task_session_repo
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    repo.unregister(task_id);
}

/// Finds the active task associated with a Telegram message.
pub fn resolve_task_id_for_message(chat_id: i64, message_id: i64) -> Option<String> {
    let target_key = TaskSessionRepo::chat_key(chat_id, message_id);
    let mut repo = PROCESS_CACHES
        .task_session_repo
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    repo.resolve(None, Some(&target_key))
        .map(|ctx| ctx.task_id().to_string())
}

/// Saves a request for later reuse by its creator.
pub fn store_slave_request(creator: i64, request: &TaskRequest) {
    let mut cache = PROCESS_CACHES
        .slave_req
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(creator.to_string(), request.clone());
}

/// Looks up a creator's most recent task request.
pub fn load_slave_request(creator: i64) -> Option<TaskRequest> {
    let cache = PROCESS_CACHES
        .slave_req
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(&creator.to_string()).cloned()
}

/// Returns the latest backend health report.
pub fn latest_check_slave() -> Option<koipy_core::types::ipcheck::NetworkMetricResult> {
    let cache = PROCESS_CACHES
        .check_slave
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(CheckSlaveCache::UNIQ_KEY).cloned()
}

/// Caches the latest backend health report.
pub fn store_check_slave(result: &koipy_core::types::ipcheck::NetworkMetricResult) {
    let mut cache = PROCESS_CACHES
        .check_slave
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(CheckSlaveCache::UNIQ_KEY, result.clone());
}

// ---------------------------------------------------------------------------
// `SUB_CACHE`（订阅正文缓存，TTL = `bot.cacheTime`）
// ---------------------------------------------------------------------------

/// Returns the cached subscription body while its age is within the configured lifetime.
pub fn cached_sub_raw(url: &str, cache_time: i64, now: f64) -> Option<String> {
    if cache_time <= 0 {
        return None;
    }
    let mut cache = PROCESS_CACHES.sub.lock().unwrap_or_else(|error| error.into_inner());
    let (raw, stored_at) = cache.get(&url.to_owned())?;
    if subscription_is_fresh(cache_time, now, *stored_at) {
        return Some(raw.clone());
    }
    cache.retain(|key, _| key != url);
    None
}

fn subscription_is_fresh(ttl: i64, now: f64, stored_at: f64) -> bool {
    ttl > 0 && now - stored_at <= ttl as f64
}

fn document_subscription(url: &str) -> bool {
    url.starts_with("tg://") || url.starts_with("invite://")
}

pub fn cleanup_subscription_cache(cache_time: i64, now: f64) -> usize {
    let clean = |cache: &Mutex<SubCache>, ttl| {
        let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
        let previous = cache.len();
        remove_expired_subscriptions(&mut cache, ttl, now);
        previous - cache.len()
    };
    clean(&PROCESS_CACHES.sub, cache_time) + clean(&PROCESS_CACHES.document_sub, TASK_CACHE_TTL_SECONDS as i64)
}

fn remove_expired_subscriptions(cache: &mut SubCache, ttl: i64, now: f64) {
    cache.retain(|_, (_, stored_at)| subscription_is_fresh(ttl, now, *stored_at));
}

fn subscription_cache(url: &str) -> &Mutex<SubCache> {
    if document_subscription(url) {
        &PROCESS_CACHES.document_sub
    } else {
        &PROCESS_CACHES.sub
    }
}

pub fn store_sub_raw(url: &str, raw: &str, now: f64) {
    let mut cache = subscription_cache(url)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.insert(url.to_owned(), (raw.to_owned(), now));
}

pub fn cached_document_subscription(url: &str) -> Option<String> {
    if !document_subscription(url) {
        return None;
    }
    let now = crate::miaospeed::task_types::now_secs();
    let mut cache = PROCESS_CACHES
        .document_sub
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let (raw, stored_at) = cache.get(&url.to_owned())?;
    if subscription_is_fresh(TASK_CACHE_TTL_SECONDS as i64, now, *stored_at) {
        return Some(raw.clone());
    }
    cache.retain(|key, _| key != url);
    None
}

/// 记录某条回复消息里的文档 id。
pub fn store_reply_document(chat_id: i64, message_id: i32, document_id: i64) {
    let mut cache = PROCESS_CACHES
        .reply_doc
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(format!("{chat_id}:{message_id}"), document_id);
}

/// 取回复文档 id（任务构造与执行共用）。
pub fn reply_document_id(chat_id: i64, message_id: i32) -> Option<i64> {
    let cache = PROCESS_CACHES
        .reply_doc
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(&format!("{chat_id}:{message_id}")).copied()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn cache_constants_match_python() {
        assert_eq!(TASK_CACHE_MAX_SIZE, 256);
        assert_eq!(TASK_CACHE_TTL_SECONDS, 1800);
    }

    #[test]
    fn accept_cache_capacity_is_100_and_evicts_oldest() {
        let caches = ProcessCaches::new();
        {
            let mut accept = lock(&caches.accept);
            for i in 0..100 {
                accept.insert(format!("k{i}"), SelectionCache::default());
            }
            assert_eq!(accept.len(), 100);
            accept.insert("overflow".to_string(), SelectionCache::default());
            assert_eq!(accept.len(), 100, "容量恒为 100");
            assert!(!accept.contains_key(&"k0".to_string()), "最旧键应被淘汰");
            assert!(accept.contains_key(&"overflow".to_string()));
        }
    }

    #[test]
    fn slave_req_cache_capacity_is_100() {
        let caches = ProcessCaches::new();
        {
            let mut cache = lock(&caches.slave_req);
            for i in 0..100 {
                cache.insert(format!("m{i}"), TaskRequest::default());
            }
            assert_eq!(cache.len(), 100);
            cache.insert("m100".to_string(), TaskRequest::default());
            assert_eq!(cache.len(), 100);
            assert!(!cache.contains_key(&"m0".to_string()));
        }
    }

    #[test]
    fn check_slave_cache_starts_empty() {
        let caches = ProcessCaches::new();
        assert!(lock(&caches.check_slave).is_empty());
    }

    #[test]
    fn invite_caches_start_empty() {
        let caches = ProcessCaches::new();
        assert!(lock(&caches.invite).is_empty());
        assert!(lock(&caches.bot_message).is_empty());
        assert!(lock(&caches.invite_session).is_empty());
    }

    #[test]
    fn task_session_repo_starts_empty() {
        let caches = ProcessCaches::new();
        let repo = lock(&caches.task_session_repo);
        assert_eq!(repo.session_count(), 0);
        assert_eq!(repo.target_count(), 0);
    }

    #[test]
    fn process_caches_global_is_reachable() {
        // 只读访问，确认单例可初始化。
        assert!(lock(&PROCESS_CACHES.check_slave).is_empty());
    }

    #[test]
    fn task_session_registers_resolves_and_unregisters() {
        // 全局仓库：用唯一坐标避免与其它用例串味。
        let guard = register_task_session("t-cache-unit", 4_242, 99);
        assert_eq!(resolve_task_id_for_message(4_242, 99).as_deref(), Some("t-cache-unit"));
        assert_eq!(guard.task_id(), "t-cache-unit");

        drop(guard);
        assert_eq!(resolve_task_id_for_message(4_242, 99), None, "守卫析构后应注销");
    }
    // ---- SUB_CACHE（bot.cacheTime） ----

    #[test]
    fn sub_cache_respects_ttl() {
        let url = "https://example.invalid/sub-ttl";
        store_sub_raw(url, "proxies: []", 1000.0);
        // 未过期
        assert_eq!(cached_sub_raw(url, 60, 1030.0).as_deref(), Some("proxies: []"));
        // An entry remains valid at the exact expiry boundary.
        assert_eq!(cached_sub_raw(url, 60, 1060.0).as_deref(), Some("proxies: []"));
        // 过期
        assert_eq!(cached_sub_raw(url, 60, 1061.0), None);
    }

    #[test]
    fn sub_cache_zero_and_negative_ttl_never_hit() {
        let url = "https://example.invalid/sub-zero";
        store_sub_raw(url, "x", 10.0);
        // cacheTime=0 → 每次都重新拉
        assert_eq!(cached_sub_raw(url, 0, 10.0), None);
        // A negative lifetime disables cache hits.
        assert_eq!(cached_sub_raw(url, -1, 10.0), None);
    }

    #[test]
    fn reply_document_id_roundtrip() {
        store_reply_document(7_001, 99, 123_456);
        assert_eq!(reply_document_id(7_001, 99), Some(123_456));
        assert_eq!(reply_document_id(7_001, 100), None);
    }

    #[test]
    fn subscription_sweep_evicts_expired_entries_without_a_lookup() {
        let mut cache = SubCache::new(100);
        cache.insert("expired".into(), ("old".into(), 100.0));
        cache.insert("fresh".into(), ("new".into(), 200.0));
        remove_expired_subscriptions(&mut cache, 60, 210.0);
        assert!(!cache.contains(&"expired".into()));
        assert!(cache.contains(&"fresh".into()));
        remove_expired_subscriptions(&mut cache, 0, 210.0);
        assert!(cache.is_empty());
    }

    #[test]
    fn document_subscription_expires_with_its_task_session() {
        let now = crate::miaospeed::task_types::now_secs();
        let url = "tg://cache-duration-test";
        store_sub_raw(url, "proxies: []", now - 1.0);
        assert_eq!(cached_document_subscription(url).as_deref(), Some("proxies: []"));
        store_sub_raw(url, "expired", now - TASK_CACHE_TTL_SECONDS as f64 - 1.0);
        assert!(cached_document_subscription(url).is_none());
    }
}
