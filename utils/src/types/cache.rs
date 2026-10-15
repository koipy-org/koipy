//! 有界 + TTL 缓存与任务会话仓库，对应 Python `utils/types/cache.py`
//! 及其依赖的 `utils/helper.py::LastUpdatedOrderedDict`。
//!
//! 语义对照要点（均以 Python 为基线，测试逐条对齐）：
//! - [`LastUpdatedOrderedMap`] 对应 `LastUpdatedOrderedDict`：按**插入顺序**排列，
//!   超容量时淘汰最旧键；重复写入会先删旧位再追加（相当于「最近更新」刷新，
//!   整体是 LRU 语义，而非 FIFO）。
//! - [`TimedBoundedCache`] 对应 `TimedBoundedCache`：值以 `(value, 单调时间戳)`
//!   存储；`get`/`contains`/`insert` 惰性清理过期项；`pop` **不检查过期**；
//!   `ttl == 0` 表示永不过期。过期判定为严格大于（`now - ts > ttl`）。
//! - [`CheckSlaveCache`] 对应 `CheckSlaveCache`：容量 99、无 TTL，只接受
//!   [`NetworkMetricResult`]（类型检查交给 Rust 类型系统）。
//! - [`TaskSessionRepository`] 对应 `TaskSessionRepository`：`sessions`
//!   （task_id → 会话）与 `targets`（target_key → task_id）两张表的联动。
//!
//! 相对原版的设计取舍（已在汇报中说明）：
//! 1. Python 是 asyncio 单线程，这些结构本身**不加锁**；Rust 侧结构同样只提供
//!    `&mut self` 接口，进程级共享由调用方用 `Mutex` 包裹（见 `bot/src/cache.rs`）。
//! 2. 原版 `TaskContext.session_registry` 是对仓库自身的反向引用（Python GC 可回收
//!    环）。Rust 侧仓库以 `Arc` 共享，消费者本就持有句柄，故省略该反向引用以免
//!    形成 `Arc` 环泄漏；[`TaskSession`] 只暴露会话本身需要的字段。
//! 3. `ttl_seconds` 用 `u64` 表达，负值/非整数的 `TypeError`/`ValueError` 由类型系统
//!    替代（编译期即拒绝）。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::types::ipcheck::NetworkMetricResult;

// ---------------------------------------------------------------------------
// 时钟
// ---------------------------------------------------------------------------

/// 单调时钟抽象（对应原版的 `time.monotonic()`）。可注入假时钟做离线测试。
pub trait Clock: Send + Sync {
    /// 单调递增的秒数（原点任意，只需保证不倒退）。
    fn now(&self) -> f64;
}

/// 系统单调时钟。以进程内首次取值为原点，避免 `Instant` 无法直接取秒的局限。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> f64 {
        static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

/// 可手动推进的时钟（测试用）。克隆共享同一时间原点。
#[derive(Debug, Clone, Default)]
pub struct ManualClock {
    now: Arc<Mutex<f64>>,
}

impl ManualClock {
    pub fn new(start: f64) -> Self {
        Self {
            now: Arc::new(Mutex::new(start)),
        }
    }

    /// 直接设置当前时间。
    pub fn set(&self, t: f64) {
        *self.now.lock().unwrap_or_else(|e| e.into_inner()) = t;
    }

    /// 前进 `delta` 秒。
    pub fn advance(&self, delta: f64) {
        let mut guard = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *guard += delta;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> f64 {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ---------------------------------------------------------------------------
// LastUpdatedOrderedMap（对应 LastUpdatedOrderedDict）
// ---------------------------------------------------------------------------

/// 对应 Python `utils/helper.py::LastUpdatedOrderedDict`。
///
/// - `capacity == 0` 表示无界（原版 `if self._capacity > 0` 的语义）。
/// - 写入时若容量已满，先淘汰**最旧**（最早插入/最早被刷新）的键。
/// - 重复写入先删除旧位再追加，使该键移到末尾（「最近更新」刷新）。
///
/// 实现用 `Vec<(K, V)>` 线性查找 —— 与原版 `bot/queue` 里的 `BoundedOrderedMap`
/// 同一取舍；本仓库中容量都很小（≤256），足够。
#[derive(Debug, Clone)]
pub struct LastUpdatedOrderedMap<K, V> {
    capacity: usize,
    entries: Vec<(K, V)>,
}

impl<K: Eq, V> LastUpdatedOrderedMap<K, V> {
    /// `capacity == 0` 表示无界（对齐原版 `max_size <= 0`）。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
        }
    }

    /// 无界映射。
    pub fn unbounded() -> Self {
        Self::new(0)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// 按插入顺序遍历键。
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(k, _)| k)
    }

    /// 按插入顺序遍历键值对。
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    /// 对应原版 `__setitem__`：满员淘汰最旧，重复键移到末尾后追加。
    pub fn insert(&mut self, key: K, value: V) {
        let is_contain = self.contains_key(&key);
        if self.capacity > 0 {
            if self.entries.len() - usize::from(is_contain) >= self.capacity {
                // 淘汰最旧（原版 `popitem(last=False)`）。
                self.entries.remove(0);
            }
            if is_contain {
                self.entries.retain(|(k, _)| k != &key);
            }
        }
        self.entries.push((key, value));
    }

    /// 对应原版 `pop(key, None)`。
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(pos).1)
    }

    /// 淘汰并返回最旧的键值对（原版 `popitem(last=False)`）。
    pub fn pop_oldest(&mut self) -> Option<(K, V)> {
        if self.entries.is_empty() {
            None
        } else {
            Some(self.entries.remove(0))
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------------------------------------------------------------------------
// TimedBoundedCache
// ---------------------------------------------------------------------------

/// 对应 Python `TimedBoundedCache`：有界 + TTL 缓存。
///
/// 值内部以 `(value, 时间戳)` 存放；`ttl_seconds == 0` 表示永不过期。
#[derive(Debug, Clone)]
pub struct TimedBoundedCache<K, V, C = SystemClock> {
    ttl_seconds: u64,
    clock: C,
    inner: LastUpdatedOrderedMap<K, (V, f64)>,
}

impl<K: Eq + Clone, V> TimedBoundedCache<K, V, SystemClock> {
    /// 默认使用系统单调时钟。`max_size == 0` 表示无界。
    pub fn new(max_size: usize, ttl_seconds: u64) -> Self {
        Self::with_clock(max_size, ttl_seconds, SystemClock)
    }
}

impl<K: Eq + Clone, V, C: Clock> TimedBoundedCache<K, V, C> {
    /// 使用自定义时钟构造（测试注入假时钟）。
    pub fn with_clock(max_size: usize, ttl_seconds: u64, clock: C) -> Self {
        Self {
            ttl_seconds,
            clock,
            inner: LastUpdatedOrderedMap::new(max_size),
        }
    }

    pub fn ttl_seconds(&self) -> u64 {
        self.ttl_seconds
    }

    /// 原始长度（含尚未惰性清理的过期项，与原版 `len(self)` 一致）。
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.inner.capacity()
    }

    /// 按插入顺序遍历键（不过期判定）。
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.inner.keys()
    }

    fn is_expired(&self, timestamp: f64) -> bool {
        if self.ttl_seconds == 0 {
            return false;
        }
        self.clock.now() - timestamp > self.ttl_seconds as f64
    }

    /// 对应 `__setitem__`：先 `cleanup()` 再以当前时间戳写入。
    pub fn insert(&mut self, key: K, value: V) {
        self.cleanup();
        let ts = self.clock.now();
        self.inner.insert(key, (value, ts));
    }

    /// 对应 `get`：命中过期项时惰性删除并返回 `None`。
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let expired = match self.inner.get(key) {
            None => return None,
            Some((_, ts)) => self.is_expired(*ts),
        };
        if expired {
            self.inner.remove(key);
            return None;
        }
        self.inner.get(key).map(|(value, _)| value)
    }

    /// 对应 `__contains__`：命中过期项时惰性删除并返回 `false`。
    pub fn contains(&mut self, key: &K) -> bool {
        let expired = match self.inner.get(key) {
            None => return false,
            Some((_, ts)) => self.is_expired(*ts),
        };
        if expired {
            self.inner.remove(key);
            return false;
        }
        true
    }

    /// 对应 `pop`：**不做过期判定**，直接移除并返回原值。
    pub fn pop(&mut self, key: &K) -> Option<V> {
        self.inner.remove(key).map(|(value, _)| value)
    }

    /// 对应 `cleanup`：清理全部过期项并返回清理数量。`ttl == 0` 时直接返回 0。
    pub fn cleanup(&mut self) -> usize {
        if self.ttl_seconds == 0 {
            return 0;
        }
        let now = self.clock.now();
        let ttl = self.ttl_seconds as f64;
        let expired: Vec<K> = self
            .inner
            .iter()
            .filter(|(_, (_, ts))| now - *ts > ttl)
            .map(|(k, _)| k.clone())
            .collect();
        for key in &expired {
            self.inner.remove(key);
        }
        expired.len()
    }
}

// ---------------------------------------------------------------------------
// CheckSlaveCache
// ---------------------------------------------------------------------------

/// 对应 Python `CheckSlaveCache`：容量 99、无 TTL，只缓存后端连通性检查结果。
///
/// 原版 `__setitem__` 里的 `isinstance(value, NetworkMetricResult)` 检查
/// 由 Rust 类型系统在编译期保证。
#[derive(Debug, Clone)]
pub struct CheckSlaveCache {
    inner: LastUpdatedOrderedMap<String, NetworkMetricResult>,
}

impl Default for CheckSlaveCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CheckSlaveCache {
    /// 对应原版 `UNIQ_KEY = "latest"`。
    pub const UNIQ_KEY: &'static str = "latest";

    pub fn new() -> Self {
        Self {
            inner: LastUpdatedOrderedMap::new(99),
        }
    }

    pub fn insert(&mut self, key: impl Into<String>, value: NetworkMetricResult) {
        self.inner.insert(key.into(), value);
    }

    pub fn get(&self, key: &str) -> Option<&NetworkMetricResult> {
        self.inner.iter().find(|(k, _)| k.as_str() == key).map(|(_, v)| v)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.inner.iter().any(|(k, _)| k.as_str() == key)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

// ---------------------------------------------------------------------------
// TaskSessionRepository
// ---------------------------------------------------------------------------

/// 任务会话在仓库中需要暴露的最小接口。
///
/// 对应 Python `TaskContext` 中与仓库交互的部分（`task_id` / `target_key`）。
/// `set_target_key` 以 `&self` 暴露，由实现方自行提供内部可变性 —— 对应 Python
/// 里 `context.target_key = ...` 对共享对象的原地改写。
pub trait TaskSession: Send + Sync + std::fmt::Debug {
    fn task_id(&self) -> &str;
    fn target_key(&self) -> Option<String>;
    fn set_target_key(&self, key: Option<String>);
}

/// 对应 Python `TaskSessionRepository`：会话表（task_id → 会话）与
/// 目标表（target_key → task_id）的联动管理。
///
/// 设计取舍：原版把两张 `MutableMapping` 注入仓库；Rust 侧由仓库直接持有
/// 两张 [`TimedBoundedCache`]（原版这两张表也仅经仓库使用），行为等价。
/// 原版 `session_registry` 反向引用被省略（见模块文档）。
#[derive(Debug)]
pub struct TaskSessionRepository<C: TaskSession + ?Sized, Clk: Clock = SystemClock> {
    sessions: TimedBoundedCache<String, Arc<C>, Clk>,
    targets: TimedBoundedCache<String, String, Clk>,
}

impl<C: TaskSession + ?Sized> TaskSessionRepository<C, SystemClock> {
    /// 使用系统时钟构造。
    pub fn new(max_size: usize, ttl_seconds: u64) -> Self {
        Self {
            sessions: TimedBoundedCache::new(max_size, ttl_seconds),
            targets: TimedBoundedCache::new(max_size, ttl_seconds),
        }
    }
}

impl<C: TaskSession + ?Sized, Clk: Clock> TaskSessionRepository<C, Clk> {
    /// 注入自定义时钟（两张表共享同一时间原点）。
    pub fn with_clock(max_size: usize, ttl_seconds: u64, clock: Clk) -> Self
    where
        Clk: Clone,
    {
        Self {
            sessions: TimedBoundedCache::with_clock(max_size, ttl_seconds, clock.clone()),
            targets: TimedBoundedCache::with_clock(max_size, ttl_seconds, clock),
        }
    }

    /// 对应 `chat_key`：普通消息的目标键。
    pub fn chat_key(chat_id: i64, message_id: i64) -> String {
        format!("chat:{chat_id}:{message_id}")
    }

    /// 对应 `inline_key`：inline 消息的目标键。
    pub fn inline_key(inline_message_id: &str) -> String {
        format!("inline:{inline_message_id}")
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// 对应 `register`：登记会话并维护目标表。同一 task_id 目标变化时先摘除旧目标。
    pub fn register(&mut self, context: Arc<C>) {
        let task_id = context.task_id().to_string();
        // 先取出旧会话的目标键（`get` 会惰性清理过期项）。
        let previous_target: Option<Option<String>> = self.sessions.get(&task_id).map(|c| c.target_key());
        if let Some(prev_target) = previous_target
            && prev_target != context.target_key()
            && let Some(tk) = prev_target
        {
            self.remove_target(&tk, &task_id);
        }
        self.sessions.insert(task_id.clone(), Arc::clone(&context));
        if let Some(tk) = context.target_key() {
            self.targets.insert(tk, task_id);
        }
    }

    /// 对应 `resolve`：优先按 task_id 解析，否则按 target_key 解析；
    /// 目标表指向已不存在的会话时顺手清理目标项。
    pub fn resolve(&mut self, task_id: Option<&str>, target_key: Option<&str>) -> Option<Arc<C>> {
        if let Some(tid) = task_id {
            return self.sessions.get(&tid.to_string()).cloned();
        }
        if let Some(tk) = target_key {
            let resolved = self.targets.get(&tk.to_string()).cloned();
            if let Some(resolved_task_id) = resolved {
                let context = self.sessions.get(&resolved_task_id).cloned();
                if context.is_none() {
                    self.remove_target(tk, &resolved_task_id);
                }
                return context;
            }
        }
        None
    }

    /// 对应 `rebind`：把运行中的任务从旧目标迁移到新目标。会话不存在时返回 `false`。
    pub fn rebind(&mut self, task_id: &str, old_target_key: &str, new_target_key: &str) -> bool {
        let Some(context) = self.sessions.get(&task_id.to_string()).cloned() else {
            return false;
        };
        self.remove_target(old_target_key, task_id);
        let current = context.target_key();
        if current.as_deref() != Some(old_target_key)
            && let Some(tk) = current
        {
            self.remove_target(&tk, task_id);
        }
        context.set_target_key(normalize_key(new_target_key));
        self.sessions.insert(task_id.to_string(), context);
        if !new_target_key.is_empty() {
            self.targets.insert(new_target_key.to_string(), task_id.to_string());
        }
        true
    }

    /// 对应 `unregister`：移除会话并摘除其目标项。
    pub fn unregister(&mut self, task_id: &str) {
        if let Some(context) = self.sessions.pop(&task_id.to_string())
            && let Some(tk) = context.target_key()
        {
            self.remove_target(&tk, task_id);
        }
    }

    /// 对应 `track` 的 `async with`：登记会话，`Drop` 时自动注销。
    pub fn track(&mut self, context: Arc<C>) -> TrackGuard<'_, C, Clk> {
        let task_id = context.task_id().to_string();
        self.register(context);
        TrackGuard { repo: self, task_id }
    }

    /// 对应 `_remove_target`：仅当目标表确实指向该 task_id 时才摘除。
    fn remove_target(&mut self, target_key: &str, task_id: &str) {
        if target_key.is_empty() {
            return;
        }
        let points_to_task = self
            .targets
            .get(&target_key.to_string())
            .is_some_and(|mapped| mapped == task_id);
        if points_to_task {
            self.targets.pop(&target_key.to_string());
        }
    }
}

/// 空字符串归一为 `None`（原版用真值判断，`""` 与 `None` 等价）。
fn normalize_key(key: &str) -> Option<String> {
    if key.is_empty() { None } else { Some(key.to_string()) }
}

/// [`TaskSessionRepository::track`] 返回的守卫：`Drop` 时注销对应会话。
pub struct TrackGuard<'a, C: TaskSession + ?Sized, Clk: Clock> {
    repo: &'a mut TaskSessionRepository<C, Clk>,
    task_id: String,
}

impl<C: TaskSession + ?Sized, Clk: Clock> std::fmt::Debug for TrackGuard<'_, C, Clk> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackGuard").field("task_id", &self.task_id).finish()
    }
}

impl<C: TaskSession + ?Sized, Clk: Clock> Drop for TrackGuard<'_, C, Clk> {
    fn drop(&mut self) {
        self.repo.unregister(&self.task_id);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Mutex as StdMutex;

    fn keys_of<K: Eq + Clone, V, C: Clock>(cache: &TimedBoundedCache<K, V, C>) -> Vec<K> {
        cache.keys().cloned().collect()
    }

    // --- LastUpdatedOrderedMap：与 Python 基线逐条对照 ---

    #[test]
    fn last_updated_evicts_oldest_and_refreshes_on_reset() {
        // 基线：cap=2, [a,b] → set c → [b,c] → re-set b → [c,b] → set d → [b,d]
        let mut map = LastUpdatedOrderedMap::new(2);
        map.insert("a", 1);
        map.insert("b", 2);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec!["a", "b"]);
        map.insert("c", 3);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec!["b", "c"]);
        map.insert("b", 20);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec!["c", "b"]);
        assert_eq!(map.get(&"b"), Some(&20));
        map.insert("d", 4);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec!["b", "d"]);
    }

    #[test]
    fn last_updated_unbounded_keeps_everything() {
        let mut map = LastUpdatedOrderedMap::unbounded();
        for i in 0..1000 {
            map.insert(i, i);
        }
        assert_eq!(map.len(), 1000);
    }

    #[test]
    fn last_updated_remove_returns_value() {
        let mut map = LastUpdatedOrderedMap::new(4);
        map.insert("k", "v");
        assert_eq!(map.remove(&"k"), Some("v"));
        assert_eq!(map.remove(&"k"), None);
    }

    // --- TimedBoundedCache：与 Python 基线逐条对照 ---

    #[test]
    fn ttl_expiry_is_strictly_greater_than() {
        // 基线：ttl=10；t=1010（差 10）仍命中，t=1010.1 过期
        let clock = ManualClock::new(1000.0);
        let mut cache = TimedBoundedCache::with_clock(3, 10, clock.clone());
        cache.insert("a", 1);
        assert_eq!(cache.get(&"a"), Some(&1));
        clock.set(1010.0);
        assert_eq!(cache.get(&"a"), Some(&1), "恰好等于 ttl 不应过期");
        clock.set(1010.1);
        assert_eq!(cache.get(&"a"), None, "超过 ttl 应过期");
        assert!(!cache.contains(&"a"));
    }

    #[test]
    fn insert_triggers_cleanup_like_python() {
        // 基线：ttl=5；x@1000；t=2000 时写 y 会先清掉 x
        let clock = ManualClock::new(1000.0);
        let mut cache = TimedBoundedCache::with_clock(10, 5, clock.clone());
        cache.insert("x", 1);
        clock.set(2000.0);
        cache.insert("y", 2);
        assert_eq!(keys_of(&cache), vec!["y"], "写入前应清掉过期的 x");
        clock.set(2006.0);
        assert_eq!(cache.cleanup(), 1, "y 在 2006 已过期");
        assert!(cache.is_empty());
    }

    #[test]
    fn cleanup_returns_expired_count_only() {
        let clock = ManualClock::new(0.0);
        let mut cache = TimedBoundedCache::with_clock(10, 5, clock.clone());
        cache.insert("a", 1);
        clock.set(3.0);
        cache.insert("b", 2);
        clock.set(6.0);
        // a 差 6>5 过期；b 差 3 未过期
        assert_eq!(cache.cleanup(), 1);
        assert_eq!(keys_of(&cache), vec!["b"]);
        assert_eq!(cache.cleanup(), 0);
    }

    #[test]
    fn ttl_zero_never_expires() {
        let clock = ManualClock::new(0.0);
        let mut cache = TimedBoundedCache::with_clock(2, 0, clock.clone());
        cache.insert("k", 1);
        clock.set(9_999_999.0);
        assert_eq!(cache.get(&"k"), Some(&1));
        assert_eq!(cache.cleanup(), 0);
    }

    #[test]
    fn pop_ignores_expiry_and_missing_returns_none() {
        // 基线：pop 不检查过期；缺失键返回 default
        let clock = ManualClock::new(0.0);
        let mut cache = TimedBoundedCache::with_clock(2, 1, clock.clone());
        cache.insert("e", 5);
        clock.set(9_999_999.0);
        assert_eq!(cache.pop(&"e"), Some(5), "pop 对过期项仍返回值");
        assert_eq!(cache.pop(&"e"), None);
        assert_eq!(cache.pop(&"missing"), None);
    }

    #[test]
    fn capacity_eviction_still_applies_with_ttl() {
        let clock = ManualClock::new(0.0);
        let mut cache = TimedBoundedCache::with_clock(2, 3600, clock.clone());
        cache.insert("a", 1);
        cache.insert("b", 2);
        cache.insert("c", 3);
        assert_eq!(keys_of(&cache), vec!["b", "c"]);
    }

    #[test]
    fn contains_missing_is_false() {
        let mut cache: TimedBoundedCache<&str, i32> = TimedBoundedCache::new(4, 100);
        assert!(!cache.contains(&"nope"));
    }

    // --- CheckSlaveCache ---

    #[test]
    fn check_slave_cache_uses_uniq_key_and_capacity_99() {
        let mut cache = CheckSlaveCache::new();
        assert!(!cache.contains(CheckSlaveCache::UNIQ_KEY));
        cache.insert(CheckSlaveCache::UNIQ_KEY, NetworkMetricResult::default());
        assert!(cache.contains(CheckSlaveCache::UNIQ_KEY));
        assert!(cache.get(CheckSlaveCache::UNIQ_KEY).is_some());

        // 容量 99：写第 100 个不同键时淘汰最旧。
        for i in 0..99 {
            cache.insert(format!("k{i}"), NetworkMetricResult::default());
        }
        assert_eq!(cache.len(), 99);
        cache.insert("overflow", NetworkMetricResult::default());
        assert_eq!(cache.len(), 99, "容量上限恒为 99");
        assert!(!cache.contains(CheckSlaveCache::UNIQ_KEY), "最旧的键应被淘汰");
        assert!(cache.contains("overflow"));
    }

    // --- TaskSessionRepository ---

    #[derive(Debug)]
    struct MockSession {
        task_id: String,
        target_key: StdMutex<Option<String>>,
    }

    impl MockSession {
        fn new(task_id: &str, target_key: Option<&str>) -> Arc<Self> {
            Arc::new(Self {
                task_id: task_id.to_string(),
                target_key: StdMutex::new(target_key.map(str::to_string)),
            })
        }
    }

    impl TaskSession for MockSession {
        fn task_id(&self) -> &str {
            &self.task_id
        }
        fn target_key(&self) -> Option<String> {
            self.target_key.lock().unwrap().clone()
        }
        fn set_target_key(&self, key: Option<String>) {
            *self.target_key.lock().unwrap() = key;
        }
    }

    #[test]
    fn key_builders_match_python() {
        assert_eq!(TaskSessionRepository::<MockSession>::chat_key(5, 9), "chat:5:9");
        assert_eq!(TaskSessionRepository::<MockSession>::inline_key("abc"), "inline:abc");
    }

    #[test]
    fn register_resolve_and_unregister_roundtrip() {
        // 与 Python 基线对照
        let mut repo = TaskSessionRepository::<MockSession>::new(256, 1800);
        let c1 = MockSession::new("t1", Some("k1"));
        repo.register(Arc::clone(&c1));

        assert!(repo.resolve(Some("t1"), None).is_some());
        assert!(repo.resolve(None, Some("k1")).is_some());
        assert_eq!(repo.session_count(), 1);
        assert_eq!(repo.target_count(), 1);

        repo.unregister("t1");
        assert_eq!(repo.session_count(), 0);
        assert_eq!(repo.target_count(), 0);
        assert!(repo.resolve(Some("t1"), None).is_none());
        assert!(repo.resolve(None, Some("k1")).is_none());
        assert!(repo.resolve(Some("nope"), None).is_none());
    }

    #[test]
    fn rebind_moves_target_and_drops_stale() {
        let mut repo = TaskSessionRepository::<MockSession>::new(256, 1800);
        let c1 = MockSession::new("t1", Some("k1"));
        repo.register(Arc::clone(&c1));

        assert!(repo.rebind("t1", "k1", "k2"));
        assert_eq!(c1.target_key().as_deref(), Some("k2"));
        assert!(repo.resolve(None, Some("k2")).is_some());
        assert!(repo.resolve(None, Some("k1")).is_none(), "旧目标应被摘除");
        assert!(!repo.rebind("missing", "k1", "k2"));
    }

    #[test]
    fn re_register_with_new_target_replaces_old_target() {
        let mut repo = TaskSessionRepository::<MockSession>::new(256, 1800);
        repo.register(MockSession::new("t1", Some("k1")));
        repo.register(MockSession::new("t1", Some("k3")));
        assert!(repo.resolve(None, Some("k3")).is_some());
        assert!(repo.resolve(None, Some("k1")).is_none());
        assert_eq!(repo.target_count(), 1);
    }

    #[test]
    fn resolve_cleans_dangling_target() {
        // 会话被 TTL 清掉后，目标表残留项应在 resolve 时被顺手清理。
        let clock = ManualClock::new(0.0);
        let mut repo = TaskSessionRepository::<MockSession, ManualClock>::with_clock(256, 10, clock.clone());
        repo.register(MockSession::new("t1", Some("k1")));
        clock.set(11.0);
        assert!(repo.resolve(None, Some("k1")).is_none());
        assert_eq!(repo.target_count(), 0, "悬空目标应被清理");
    }

    #[test]
    fn ttl_expires_sessions() {
        let clock = ManualClock::new(0.0);
        let mut repo = TaskSessionRepository::<MockSession, ManualClock>::with_clock(256, 10, clock.clone());
        repo.register(MockSession::new("t1", Some("k1")));
        assert!(repo.resolve(Some("t1"), None).is_some());
        clock.set(11.0);
        assert!(repo.resolve(Some("t1"), None).is_none());
    }

    #[test]
    fn track_guard_unregisters_on_drop() {
        let mut repo = TaskSessionRepository::<MockSession>::new(256, 1800);
        {
            // guard 持有 `&mut repo`，存活期间不能再读 repo；这里只验证登记与注销配平。
            let _guard = repo.track(MockSession::new("t1", Some("k1")));
        }
        assert_eq!(repo.session_count(), 0);
        assert_eq!(repo.target_count(), 0);
    }
}
