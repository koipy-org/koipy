//! Coordinates message queues, edit cooldowns, and group rate limits.

pub mod handler;
pub mod message;
pub mod ws_message;

pub use handler::HandlerExpiryQueue;
pub use message::{DeleteRequest, EditRequest, MessageDeleteQueue, MessageEditQueue};
pub use ws_message::{ImageData, ImageSendItem, ImageSendPriority, WsMessageItem, WsMessageQueue};

use std::sync::Mutex;

use futures_util::future::BoxFuture;

/// Capacity-limited map that preserves insertion order.
#[derive(Debug)]
pub struct BoundedOrderedMap<K: Eq, V> {
    capacity: usize,
    entries: Vec<(K, V)>,
}

impl<K: Eq + Clone, V> BoundedOrderedMap<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
        }
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    /// Inserts an entry and enforces the capacity limit.
    pub fn insert(&mut self, key: K, value: V) {
        let is_contain = self.contains(&key);
        if self.capacity > 0 {
            if self.entries.len() - usize::from(is_contain) >= self.capacity {
                self.entries.clear();
            }
            if is_contain && !self.entries.is_empty() {
                self.entries.retain(|(k, _)| k != &key);
            }
        }
        self.entries.push((key, value));
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.entries.retain(|(key, value)| keep(key, value));
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 有界计数器集合（cron 共享的可变状态）。
#[derive(Debug)]
pub struct CronCounters {
    /// Counts recent messages per group.
    pub group_message_counter: Mutex<BoundedOrderedMap<i64, GroupCounter>>,
    /// Tracks the cooldown for each edited message.
    pub message_edit_cooldown: Mutex<BoundedOrderedMap<String, i64>>,
}

/// Records message activity in a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupCounter {
    pub count: u32,
    pub window_start: i64,
}

/// Telegram 消息操作抽象。cron 循环通过它离线可测；
/// grammers 实现见 [`crate::telegram::ops`]。
pub trait MessageOps: Send {
    /// Returns the message timestamp in Unix seconds or `None` if unavailable.
    fn message_date<'a>(&'a mut self, chat_id: i64, msg_id: i32) -> BoxFuture<'a, Option<i64>>;

    /// Updates the text of an existing message.
    fn edit_message_text<'a>(
        &'a mut self,
        chat_id: i64,
        msg_id: i32,
        text: &'a str,
        reply_markup: Option<&'a [Vec<crate::query::InlineButton>]>,
    ) -> BoxFuture<'a, Result<(), crate::error::Error>>;

    /// Deletes the specified message.
    fn delete_message<'a>(
        &'a mut self,
        chat_id: i64,
        msg_id: i32,
        revoke: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::Error>>;
}

/// 时钟抽象（可注入假时钟做离线测试）。
pub trait Clock: Sync {
    fn now_secs(&self) -> i64;
}

/// 系统时钟。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_secs(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }
}

/// Maximum bot messages per minute.
pub const BOT_PER_MINUTE_LIMIT: u32 = 20;
pub const MIN_EDIT_INTERVAL: i64 = 2;

impl Default for CronCounters {
    fn default() -> Self {
        Self::new()
    }
}

impl CronCounters {
    pub fn new() -> Self {
        Self {
            group_message_counter: Mutex::new(BoundedOrderedMap::new(100)),
            message_edit_cooldown: Mutex::new(BoundedOrderedMap::new(1000)),
        }
    }
}

/// Checks whether the group can receive another message.
pub fn group_rate_limit_ok(counters: &CronCounters, chat_id: i64, now: i64) -> bool {
    let mut guard = counters.group_message_counter.lock().unwrap_or_else(|e| e.into_inner());
    match guard.get_mut(&chat_id) {
        Some(counter) => {
            let time_diff = now - counter.window_start;
            if time_diff <= 60 {
                if counter.count >= BOT_PER_MINUTE_LIMIT {
                    tracing::warn!(
                        chat_id,
                        limit = BOT_PER_MINUTE_LIMIT,
                        "群组触发编辑消息频率限制（每分钟 {} 条）",
                        BOT_PER_MINUTE_LIMIT
                    );
                    return false;
                }
                counter.count += 1;
            } else {
                counter.count = 1;
                counter.window_start = now;
            }
            true
        }
        None => {
            guard.insert(
                chat_id,
                GroupCounter {
                    count: 1,
                    window_start: now,
                },
            );
            true
        }
    }
}

/// HashMap 便捷再导出（避免未使用告警的公共依赖点）。
pub type SharedCounters = std::sync::Arc<CronCounters>;

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn bounded_map_clears_when_full() {
        let mut map = BoundedOrderedMap::new(3);
        map.insert(1, "a");
        map.insert(2, "b");
        map.insert(3, "c");
        map.insert(4, "d");
        assert_eq!(map.len(), 1);
        assert!(map.contains(&4));
    }

    #[test]
    fn bounded_map_replace_keeps_capacity() {
        let mut map = BoundedOrderedMap::new(3);
        map.insert(1, "a");
        map.insert(2, "b");
        map.insert(1, "a2");
        map.insert(3, "c");
        assert_eq!(map.get(&1), Some(&"a2"));
        assert_eq!(map.len(), 3);
    }

    #[test]
    fn group_limit_at_twenty_per_minute() {
        let counters = CronCounters::new();
        for _ in 0..BOT_PER_MINUTE_LIMIT {
            assert!(group_rate_limit_ok(&counters, 42, 1000));
        }
        assert!(!group_rate_limit_ok(&counters, 42, 1030), "窗口内第 21 次应被拒");
        // 窗口过期重置
        assert!(group_rate_limit_ok(&counters, 42, 1000 + 61));
    }
}
