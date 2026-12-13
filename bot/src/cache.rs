//! 进程级缓存实例，对应 Python `bot/cache.py`。
//!
//! 原版在模块级创建一批全局缓存对象（asyncio 单线程，未加锁）。Rust 侧把它们
//! 收拢进 [`ProcessCaches`]，每个缓存各自用 `Mutex` 包裹 —— 比「一把大锁」粒度更细，
//! 也与本仓库其它共享状态（`AppState` / `queue`）的加锁风格一致。
//!
//! 与原版的差异（已在汇报中说明）：
//! 1. `INVITE_CACHE` / `BOT_MESSAGE_CACHE` 原版存 pyrogram `Message`；Rust 侧存
//!    [`MessageHandle`]（chat_id + message_id 的寻址句柄，足够编辑/删除定位）。
//! 2. `SUB_CACHE` 原版存 `(deepcopy(ClashCleaner), time.time())`；Rust 侧改用
//!    `Arc<ClashCleaner>` 共享（无需深拷贝），时间戳语义不变。
//! 3. 原版 `TASK_SESSION_CACHE` / `TASK_TARGET_CACHE` 仅经 `TASK_SESSION_REPO`
//!    使用，Rust 侧由 [`TaskSessionRepository`] 直接持有，不再单列全局。

use std::sync::{Arc, LazyLock, Mutex};

use koipy_core::types::cache::{
    CheckSlaveCache, LastUpdatedOrderedMap, TaskSession, TaskSessionRepository, TimedBoundedCache,
};

use crate::cache_invite::InviteSession;
use crate::miaospeed::task_types::TaskRequest;
use crate::query::SelectionCache;
use crate::queue::BoundedOrderedMap;

/// 对应原版 `bot/config.py::TASK_CACHE_MAX_SIZE`。
pub const TASK_CACHE_MAX_SIZE: usize = 256;
/// 对应原版 `bot/config.py::TASK_CACHE_TTL_SECONDS`。
pub const TASK_CACHE_TTL_SECONDS: u64 = 1800;

/// 消息寻址句柄：替代原版缓存里的 pyrogram `Message`。
///
/// 缓存消费者（编辑/删除被邀请人消息、bot 消息）只需要 chat_id + message_id 定位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageHandle {
    pub chat_id: i64,
    pub message_id: i32,
}

/// 会话类型擦除别名：任务会话仓库以 `dyn TaskSession` 存放（`TaskContext` 接入后实现该 trait 即可）。
pub type DynTaskSession = Arc<dyn TaskSession>;

/// `ACCEPT_CACHE` 的值形态（原版是 `dict`）。
///
/// 原版每格是一个 `msg_cache` 字典；Rust 侧换成显式的 [`SelectionCache`]，
/// 字段逐条对应字典键（`selected`/`slaves`/`slave`/`sort`/`suburl`/`request` …）。
type AcceptCache = LastUpdatedOrderedMap<String, SelectionCache>;
/// `SLAVE_REQ_CACHE` 的值形态（原版是 `SlaveRequest`）。
type SlaveReqCache = LastUpdatedOrderedMap<String, TaskRequest>;
/// `SUB_CACHE` 的值形态：`(原始订阅文本, 写入时间)`。
///
/// 原版存 `(deepcopy(ClashCleaner), time.time())`；Rust 的 `ClashCleaner` 不是 `Clone`
/// （内含解析后的 YAML 树，深拷贝代价也不低），而缓存要解决的其实是**重复拉取**，
/// 所以这里存原始文本、命中后重新清洗一次（纯 CPU，无网络）。
type SubCache = BoundedOrderedMap<String, (String, f64)>;
/// 邀请消息缓存（被邀请人原消息 / bot 消息）。
type InviteMsgCache = TimedBoundedCache<String, MessageHandle>;
/// 邀请会话缓存。
type InviteSessionCache = TimedBoundedCache<String, Arc<Mutex<InviteSession>>>;
/// 任务会话仓库（内含 `TASK_SESSION_CACHE` 与 `TASK_TARGET_CACHE`）。
pub type TaskSessionRepo = TaskSessionRepository<dyn TaskSession>;

/// 进程级缓存集合，对应原版 `bot/cache.py` 的模块级全局对象。
#[derive(Debug)]
pub struct ProcessCaches {
    /// 后端连通性检查结果缓存（原版 `CHECK_SLAVE_CACHE`）。
    pub check_slave: Mutex<CheckSlaveCache>,
    /// TG 内联按钮结果临时缓存（原版 `ACCEPT_CACHE`，容量 100）。
    pub accept: Mutex<AcceptCache>,
    /// 后端任务请求缓存（原版 `SLAVE_REQ_CACHE`，容量 100）。
    pub slave_req: Mutex<SlaveReqCache>,
    /// 订阅缓存（原版 `SUB_CACHE`，容量 100，满即整表清空）。
    pub sub: Mutex<SubCache>,
    document_sub: Mutex<SubCache>,
    /// 回复文档 id（原版直接从 `reply_to_message.document` 读取，容量 100）。
    pub reply_doc: Mutex<BoundedOrderedMap<String, i64>>,
    /// 被邀请人原消息（原版 `INVITE_CACHE`）。
    pub invite: Mutex<InviteMsgCache>,
    /// bot 发送消息的上下文关联缓存（原版 `BOT_MESSAGE_CACHE`）。
    pub bot_message: Mutex<InviteMsgCache>,
    /// 邀请相关会话缓存（原版 `INVITE_SESSION_CACHE`）。
    pub invite_session: Mutex<InviteSessionCache>,
    /// 任务会话仓库（原版 `TASK_SESSION_REPO`）。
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

/// 进程级单例，对应原版模块级全局对象。
pub static PROCESS_CACHES: LazyLock<ProcessCaches> = LazyLock::new(ProcessCaches::new);

// ---------------------------------------------------------------------------
// 任务会话（对应原版 `utils/types/task.py::TaskContext` 的仓库交互面）
// ---------------------------------------------------------------------------

/// 任务会话在会话仓库里需要的最小信息。
///
/// 原版 `TaskContext` 还携带 `state` / `selection` / `executor` / `source_message`
/// 等 UI 相关字段；Rust 侧这些各自归属（选择器状态在 `SelectionCache`、进度在
/// `miaospeed::progress`），仓库只需要 `task_id` 与 `target_key` 的联动，
/// 因此这里只实现 [`TaskSession`] 契约。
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

/// [`register_task_session`] 返回的守卫：`Drop` 时注销对应会话。
///
/// 对应原版 `submit.py::_run_chat_task` 的 `async with self.sessions.track(context)`
/// —— 任务无论正常结束、失败还是取消，都会注销会话与目标键。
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

/// 任务启动时登记会话（对应 `submit.py::_create_chat_context` + `track`）。
///
/// `target_key` 用 `chat_key(bot_msg_chat_id, bot_msg_id)`，与停止测速
/// （`stopspeed.py::resolve_conn_key`）和 callback 反查用的键一致。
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

/// 注销会话（对应 `TaskSessionRepository.unregister`）。
pub fn unregister_task_session(task_id: &str) {
    let mut repo = PROCESS_CACHES
        .task_session_repo
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    repo.unregister(task_id);
}

/// 按消息坐标反查会话（对应 `stopspeed.py::resolve_conn_key` 的 `TASK_SESSION_REPO.resolve`）。
pub fn resolve_task_id_for_message(chat_id: i64, message_id: i64) -> Option<String> {
    let target_key = TaskSessionRepo::chat_key(chat_id, message_id);
    let mut repo = PROCESS_CACHES
        .task_session_repo
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    repo.resolve(None, Some(&target_key))
        .map(|ctx| ctx.task_id().to_string())
}

// ---------------------------------------------------------------------------
// `SLAVE_REQ_CACHE`（原版按 **creator** 为键，供 `/re` 复用上一次的请求）
// ---------------------------------------------------------------------------

/// 写入 `SLAVE_REQ_CACHE[creator]`（对应 `submit.py::_run_chat_task` 的
/// `SLAVE_REQ_CACHE[slavereq.task.creator] = deepcopy(slavereq)`）。
pub fn store_slave_request(creator: i64, request: &TaskRequest) {
    let mut cache = PROCESS_CACHES
        .slave_req
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(creator.to_string(), request.clone());
}

/// 读取 `SLAVE_REQ_CACHE[creator]`（对应 `repeat.py::repeat_task` 的 `SLAVE_REQ_CACHE.get(ID)`）。
pub fn load_slave_request(creator: i64) -> Option<TaskRequest> {
    let cache = PROCESS_CACHES
        .slave_req
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(&creator.to_string()).cloned()
}

/// 读取最近一次 `/checkslave(s)` 的结果（对应原版 `CHECK_SLAVE_CACHE.get(UNIQ_KEY)`）。
pub fn latest_check_slave() -> Option<koipy_core::types::ipcheck::NetworkMetricResult> {
    let cache = PROCESS_CACHES
        .check_slave
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(CheckSlaveCache::UNIQ_KEY).cloned()
}

/// 写入 `CHECK_SLAVE_CACHE[UNIQ_KEY]`（对应 `checkslaves.py::check_to_image` 的
/// `CHECK_SLAVE_CACHE[CHECK_SLAVE_CACHE.UNIQ_KEY] = metric_result`）。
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

/// 对应 `bot/check.py::is_reload` 的**反向**判断：返回可复用的缓存正文。
///
/// 原版语义：
/// ```python
/// cache_time = CONFIG.bot.cacheTime if 0 <= CONFIG.bot.cacheTime else 60
/// if cache_time == 0: pass                      # 0 → 每次都重新拉
/// elif time.time() - sub_time <= CONFIG.bot.cacheTime: need_reload = False
/// ```
/// 注意比较用的是**配置原值**（可能是负数），所以负数等价于「永不命中」。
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
        // 正好等于 TTL 仍算命中（原版 `<=`）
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
        // 负数 → 原版比较的是配置原值，等价于永不命中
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
