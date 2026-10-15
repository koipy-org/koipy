//! 私聊限流，对应 Python `bot/myfilters/filters.py::flood_filter`。
//!
//! 原版语义（`LAST_MSG_TIME` 全局字典，按 chat_id 记录上次消息时间）：
//! - `limit <= 0`：不限流，也**不记录**时间；
//! - 非 PRIVATE 会话（且未开 `include_guest`）：不限流，也不记录；
//! - 会话首条消息：只记录，不拦截；
//! - 之后每条：`delta = now - last`，**先更新 last 再判断**；
//!   `0 < delta < limit` 视为刷屏（True = 拦截）。
//!
//! 原版有两个实现细节被如实复刻：
//! 1. 字典永不清除（每个私聊留一个时间戳，轻微内存泄漏，原版如此）；
//! 2. 用墙钟，时钟回拨时 delta 为负 → 放行；Rust 用单调时钟天然 delta >= 0，
//!    行为等价（回拨不可能发生）。

use std::collections::HashMap;
use std::time::Instant;

use crate::command::ChatKind;

/// flood 是否对该会话生效（原版在过滤器内部判 `chat.type != PRIVATE`）。
pub fn flood_applies(chat_kind: ChatKind, include_guest: bool, is_guest: bool) -> bool {
    chat_kind == ChatKind::Private || (include_guest && is_guest)
}

#[derive(Debug, Default)]
pub struct FloodLimiter {
    last: HashMap<i64, Instant>,
}

impl FloodLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回 `true` 表示应拦截（原版过滤器返回 True → stop_propagation）。
    pub fn check(&mut self, chat_id: i64, limit_secs: f64) -> bool {
        self.check_at(chat_id, limit_secs, Instant::now())
    }

    /// 可注入时钟的版本，供测试模拟时间推进。
    pub fn check_at(&mut self, chat_id: i64, limit_secs: f64, now: Instant) -> bool {
        if limit_secs <= 0.0 {
            return false;
        }
        let flooded = match self.last.get(&chat_id) {
            None => false,
            Some(prev) => {
                let delta = now.duration_since(*prev).as_secs_f64();
                0.0 < delta && delta < limit_secs
            }
        };
        self.last.insert(chat_id, now);
        flooded
    }

    /// 当前记录的会话数（测试用）。
    pub fn tracked_chats(&self) -> usize {
        self.last.len()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::time::Duration;

    fn at(secs: u64) -> Instant {
        Instant::now() + Duration::from_secs(secs)
    }

    #[test]
    fn first_message_is_never_flood() {
        let mut limiter = FloodLimiter::new();
        assert!(!limiter.check_at(1, 1.0, at(0)));
        assert_eq!(limiter.tracked_chats(), 1);
    }

    #[test]
    fn rapid_second_message_is_flood() {
        let mut limiter = FloodLimiter::new();
        assert!(!limiter.check_at(1, 0.8, at(0)));
        assert!(limiter.check_at(1, 0.8, at(0) + Duration::from_millis(300)));
        // 拦截的消息同样会刷新时间戳（原版先更新再判断）
        assert!(limiter.check_at(1, 0.8, at(0) + Duration::from_millis(500)));
        // 超过间隔后放行
        assert!(!limiter.check_at(1, 0.8, at(0) + Duration::from_secs(2)));
    }

    #[test]
    fn chats_are_isolated() {
        let mut limiter = FloodLimiter::new();
        assert!(!limiter.check_at(1, 10.0, at(0)));
        assert!(!limiter.check_at(2, 10.0, at(0)));
    }

    #[test]
    fn non_positive_limit_disables_and_does_not_record() {
        let mut limiter = FloodLimiter::new();
        assert!(!limiter.check_at(1, 0.0, at(0)));
        assert!(!limiter.check_at(1, -1.0, at(0)));
        assert_eq!(limiter.tracked_chats(), 0, "limit<=0 时原版不写入 LAST_MSG_TIME");
    }

    #[test]
    fn zero_delta_is_not_flood() {
        let mut limiter = FloodLimiter::new();
        let t = at(0);
        assert!(!limiter.check_at(1, 0.8, t));
        assert!(!limiter.check_at(1, 0.8, t), "delta == 0 时原版 0<delta 不成立");
    }

    #[test]
    fn flood_applies_only_to_private_unless_guest_included() {
        assert!(flood_applies(ChatKind::Private, false, false));
        assert!(!flood_applies(ChatKind::Group, false, false));
        // 私聊一律限流，与来宾无关；群组仅在 include_guest 且是来宾时限流
        assert!(flood_applies(ChatKind::Private, false, true));
        assert!(flood_applies(ChatKind::Group, true, true));
        assert!(!flood_applies(ChatKind::Group, true, false));
    }
}
