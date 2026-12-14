//! Tracks temporary message handlers until they expire.

use std::collections::VecDeque;
use std::sync::Mutex;

/// 到期登记项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerExpiryEntry {
    /// 逻辑句柄（例如会话 key / 监听器 id）。
    pub handle: String,
    /// Group that owns the handler.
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

    /// Registers a handler with an expiration time.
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

/// Checks whether the handler's lifetime has elapsed.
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
