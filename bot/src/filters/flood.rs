//! Limits the rate of incoming private messages.

use std::collections::HashMap;
use std::time::Instant;

use crate::command::ChatKind;

/// Determines whether the message is subject to rate limiting.
pub fn flood_applies(chat_kind: ChatKind, include_guest: bool, is_guest: bool) -> bool {
    chat_kind == ChatKind::Private || (include_guest && is_guest)
}

#[derive(Debug, Default)]
pub struct FloodLimiter {
    last: HashMap<i64, Instant>,
    callbacks: HashMap<i64, Instant>,
}

impl FloodLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_callback(&mut self, actor: i64, limit_secs: f64) -> bool {
        Self::limited(&mut self.callbacks, actor, limit_secs / 2.0, Instant::now())
    }

    /// Checks the sender's current message rate.
    pub fn check(&mut self, chat_id: i64, limit_secs: f64) -> bool {
        self.check_at(chat_id, limit_secs, Instant::now())
    }

    /// 可注入时钟的版本，供测试模拟时间推进。
    pub fn check_at(&mut self, chat_id: i64, limit_secs: f64, now: Instant) -> bool {
        Self::limited(&mut self.last, chat_id, limit_secs, now)
    }

    fn limited(last: &mut HashMap<i64, Instant>, chat_id: i64, limit_secs: f64, now: Instant) -> bool {
        if limit_secs <= 0.0 {
            return false;
        }
        let flooded = match last.get(&chat_id) {
            None => false,
            Some(prev) => {
                let delta = now.duration_since(*prev).as_secs_f64();
                0.0 < delta && delta < limit_secs
            }
        };
        last.insert(chat_id, now);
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
    #[test]
    fn callback_limits_are_independent_of_messages_and_other_actors() {
        let mut limiter = FloodLimiter::new();
        assert!(!limiter.check(1, 10.0));
        assert!(!limiter.check_callback(1, 10.0));
        assert!(!limiter.check_callback(2, 10.0));
        assert!(limiter.check_callback(1, 10.0));
        assert!(!limiter.check_callback(1, 0.0));
    }
}
