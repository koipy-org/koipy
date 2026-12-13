//! TG-05 任务队列 / 实时进度 / 消息生命周期。
//!
//! 模块划分与 Python 来源的对应关系：
//! - [`message`]   ← `bot/queue/message.py`（删除/编辑队列）
//! - [`ws_message`] ← `bot/queue/ws_message.py`（WS 消息编辑去重队列 + 图片优先队列）
//! - [`handler`]   ← `bot/queue/handler.py`（临时 handler 到期移除队列；
//!   Rust 侧为通用「到期登记簿」，供未来的临时交互使用）
//!
//! 队列的消费循环（cron）在 [`crate::cron`]。

pub mod handler;
pub mod message;
pub mod ws_message;

pub use handler::HandlerExpiryQueue;
pub use message::{DeleteRequest, EditRequest, MessageDeleteQueue, MessageEditQueue};
pub use ws_message::{ImageData, ImageSendItem, ImageSendPriority, WsMessageItem, WsMessageQueue};

use std::sync::Mutex;

use futures_util::future::BoxFuture;

/// Python `BoundedOrderedDict` 的等价实现：插入有序、**写满即整表清空**、
/// 重复写入删除旧位后追加（原版如此，不是 LRU）。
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

    /// 对应原版 `__setitem__`：满员即清空，然后追加。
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
    /// 群组编辑频率计数（原版 `GROUP_MESSAGE_COUNTER`，BoundedOrderedDict(100)）。
    pub group_message_counter: Mutex<BoundedOrderedMap<i64, GroupCounter>>,
    /// 消息编辑冷却（原版 `MESSAGE_EDIT_COOLDOWN`，BoundedOrderedDict(1000)）。
    pub message_edit_cooldown: Mutex<BoundedOrderedMap<String, i64>>,
}

/// 单个群组 60 秒窗口内的编辑计数（原版 counter_data 字典）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupCounter {
    pub count: u32,
    pub window_start: i64,
}

/// Telegram 消息操作抽象。cron 循环通过它离线可测；
/// grammers 实现见 [`crate::telegram::ops`]。
pub trait MessageOps: Send {
    /// 取消息的发送时间（Unix 秒）；消息不存在/已删时返回 `None`
    /// （对应原版 `get_messages` 抛错或 `message.empty`）。
    fn message_date<'a>(&'a mut self, chat_id: i64, msg_id: i32) -> BoxFuture<'a, Option<i64>>;

    /// 编辑消息文本（`MessageNotModified`/`MessageIdInvalid` 等以 `Err` 回，
    /// cron 会按原版语义吞掉）。
    fn edit_message_text<'a>(
        &'a mut self,
        chat_id: i64,
        msg_id: i32,
        text: &'a str,
        reply_markup: Option<&'a [Vec<crate::query::InlineButton>]>,
    ) -> BoxFuture<'a, Result<(), crate::error::Error>>;

    /// 删除消息。
    ///
    /// `revoke` 对应 pyrogram `delete_messages(..., revoke=...)`：
    /// `true` = 对双方都删（私聊里「强制删除」），`false` = 只删自己这侧
    /// （频道/超级群组一律 revoke，无法只删自己）。**默认是 `false`**，
    /// `/help`、`/version` 等都传 `false`，所以私聊里的帮助文案不会被强删。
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

/// cron 常量（原版 `cron_message.py` / `cron_queue.py`）。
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

/// 群组频率限制检查（原版 cron_message/cron_queue 共同的窗口逻辑）。
/// 返回 `false` 表示触发限制（调用方应放回队列稍后处理）。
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
        // 满员清空（原版 clear 行为，不是 FIFO 驱逐）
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
