//! 临时 handler 到期移除队列（对应 Python `bot/queue/handler.py`）。
//!
//! 原版用 pyrogram 的动态 handler（如 `/set` 按钮后的 60 秒值等待），
//! 注册进 HandlerQueue，到期由 cron 移除。Rust 侧更新循环没有动态 handler
//! 机制，这里保留同样的「到期登记簿」语义：登记一个句柄 id 与到期时长，
//! cron 取出已到期条目，由调用方执行实际的取消动作。

use std::collections::VecDeque;
use std::sync::Mutex;

/// 到期登记项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerExpiryEntry {
    /// 逻辑句柄（例如会话 key / 监听器 id）。
    pub handle: String,
    /// 分组（原版 handler group，保留语义）。
    pub group: i32,
    /// 登记后多少秒到期。
    pub seconds: u64,
    /// 登记时间（Unix 秒）。
    pub submitted_at: i64,
}

/// 临时 handler 到期队列。
#[derive(Debug, Default)]
pub struct HandlerExpiryQueue {
    inner: Mutex<VecDeque<HandlerExpiryEntry>>,
}

impl HandlerExpiryQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个到期句柄（原版 `put(h, group, second, submit_time)`）。
    pub fn put(&self, handle: impl Into<String>, group: i32, seconds: u64, submitted_at: i64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_back(HandlerExpiryEntry {
            handle: handle.into(),
            group,
            seconds,
            submitted_at,
        });
    }

    /// 取出全部条目（cron 每周期调用）。
    pub fn drain(&self) -> Vec<HandlerExpiryEntry> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 判定一条登记是否到期（原版 `cron_delete_handler` 的 `delta > second`）。
pub fn is_expired(entry: &HandlerExpiryEntry, now: i64) -> bool {
    now - entry.submitted_at > entry.seconds as i64
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn expiry_roundtrip() {
        let q = HandlerExpiryQueue::new();
        q.put("h1", 3, 10, 100);
        q.put("h2", 3, 10, 100);

        let entries = q.drain();
        assert_eq!(entries.len(), 2);
        assert!(!is_expired(&entries[0], 105));
        assert!(is_expired(&entries[0], 111));
        assert!(q.is_empty());
    }
}
