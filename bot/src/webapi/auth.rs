//! Web 配置 API 的鉴权状态机（对应 `config_api.py` 的 `_AUTH_FAIL_STATE` 一族）。
//!
//! 语义逐项对齐原版：
//! - 60 秒窗口内累计失败 8 次 → 锁定 300 秒；
//! - 锁定触发时计数与窗口重置（原版在 `record` 里做）；
//! - 清理条件：未在锁定期且最近一次失败已超出两个窗口；
//! - 密码比较用常时时间等价（原版 `hmac.compare_digest` → Rust `subtle`）。

use std::collections::HashMap;

use subtle::ConstantTimeEq;

/// 失败窗口（秒）。
pub const AUTH_WINDOW_SECONDS: f64 = 60.0;
/// 窗口内允许的最大失败次数（达到即锁定）。
pub const AUTH_MAX_FAILURES: i64 = 8;
/// 锁定时长（秒）。
pub const AUTH_LOCK_SECONDS: f64 = 300.0;

/// 单个客户端的失败状态（原版 `dict[str, dict[str, float | int]]` 的显式化）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuthFailState {
    count: i64,
    window_start: f64,
    lock_until: f64,
    last_failure: f64,
}

impl Default for AuthFailState {
    fn default() -> Self {
        Self {
            count: 0,
            window_start: 0.0,
            lock_until: 0.0,
            last_failure: 0.0,
        }
    }
}

/// 失败状态表（按客户端 key，通常是 peer 地址）。
#[derive(Debug, Default)]
pub struct AuthFailBook {
    states: HashMap<String, AuthFailState>,
}

impl AuthFailBook {
    pub fn new() -> Self {
        Self::default()
    }

    /// 原版 `_prune_auth_failures`：清掉「未锁定且最近失败超出两个窗口」的条目。
    pub fn prune(&mut self, now: f64) {
        self.states
            .retain(|_, state| !(state.lock_until <= now && state.last_failure <= now - (AUTH_WINDOW_SECONDS * 2.0)));
    }

    /// 原版 `_lockout_seconds`：剩余锁定秒数（向上取整，至少 1；未锁定返回 0）。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn lockout_seconds(&self, client: &str, now: f64) -> i64 {
        let Some(state) = self.states.get(client) else {
            return 0;
        };
        if state.lock_until <= now {
            return 0;
        }
        (state.lock_until - now).ceil().max(1.0) as i64
    }

    /// 原版 `_record_auth_failure`：窗口过期则重置；计数达上限则锁定并清零窗口。
    pub fn record_failure(&mut self, client: &str, now: f64) {
        let stale = match self.states.get(client) {
            None => true,
            Some(state) => now - state.window_start > AUTH_WINDOW_SECONDS,
        };
        let mut state = if stale {
            AuthFailState {
                window_start: now,
                last_failure: now,
                ..AuthFailState::default()
            }
        } else {
            *self.states.get(client).unwrap_or(&AuthFailState::default())
        };
        state.count += 1;
        state.last_failure = now;
        if state.count >= AUTH_MAX_FAILURES {
            state.lock_until = now + AUTH_LOCK_SECONDS;
            state.count = 0;
            state.window_start = now;
        }
        self.states.insert(client.to_string(), state);
    }

    /// 原版 `_clear_auth_failures`。
    pub fn clear(&mut self, client: &str) {
        self.states.remove(client);
    }

    #[cfg(test)]
    pub fn state_of(&self, client: &str) -> Option<AuthFailState> {
        self.states.get(client).copied()
    }
}

/// 鉴权检查的结论（由 `authorize` 返回，HTTP 层翻译为响应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthOutcome {
    /// 密码正确。
    Allow,
    /// 尚在锁定期的剩余秒数。
    Locked(i64),
    /// 密码错误（已计入失败）。
    Unauthorized,
}

/// 原版 `auth_middleware` 的鉴权判定（不含 HTTP 细节）。
///
/// - 服务器未配置密码 → 拒绝服务（HTTP 层回 503）；
/// - 锁定中 → [`AuthOutcome::Locked`]；
/// - 常时时间比较通过 → [`AuthOutcome::Allow`] 并清空失败记录；
/// - 否则记录失败 → [`AuthOutcome::Unauthorized`]。
pub fn authorize(
    book: &mut AuthFailBook,
    configured_password: &str,
    input_password: &str,
    client: &str,
    now: f64,
) -> AuthOutcome {
    if configured_password.is_empty() {
        // 与原版 503 分支对应；这里不区分错误类型，HTTP 层先检查空密码。
        return AuthOutcome::Unauthorized;
    }
    book.prune(now);
    let retry_after = book.lockout_seconds(client, now);
    if retry_after > 0 {
        return AuthOutcome::Locked(retry_after);
    }
    // 原版 hmac.compare_digest；两侧都转 bytes 后常时比较。
    let matched = input_password.as_bytes().ct_eq(configured_password.as_bytes()).into();
    if matched {
        book.clear(client);
        AuthOutcome::Allow
    } else {
        book.record_failure(client, now);
        AuthOutcome::Unauthorized
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn allows_with_correct_password_and_clears_failures() {
        let mut book = AuthFailBook::new();
        assert_eq!(
            authorize(&mut book, "pw", "wrong", "c1", 100.0),
            AuthOutcome::Unauthorized
        );
        assert_eq!(authorize(&mut book, "pw", "pw", "c1", 101.0), AuthOutcome::Allow);
        assert!(book.state_of("c1").is_none(), "成功后应清空失败记录");
    }

    #[test]
    fn locks_after_eight_failures_within_window() {
        let mut book = AuthFailBook::new();
        for i in 0..7 {
            assert_eq!(
                authorize(&mut book, "pw", "bad", "c1", 100.0 + i as f64),
                AuthOutcome::Unauthorized
            );
        }
        // 第 8 次失败触发锁定，计数清零
        assert_eq!(
            authorize(&mut book, "pw", "bad", "c1", 107.0),
            AuthOutcome::Unauthorized
        );
        let state = book.state_of("c1").expect("应有状态");
        assert_eq!(state.count, 0, "锁定触发后计数清零（原版如此）");
        assert!((state.lock_until - (107.0 + AUTH_LOCK_SECONDS)).abs() < f64::EPSILON);
        // 锁定期内即使密码正确也拒绝
        assert_eq!(
            authorize(&mut book, "pw", "pw", "c1", 110.0),
            AuthOutcome::Locked(297),
            "锁定中返回剩余秒数"
        );
    }

    #[test]
    fn lock_expires_and_window_resets() {
        let mut book = AuthFailBook::new();
        for i in 0..8 {
            let _ = authorize(&mut book, "pw", "bad", "c1", 100.0 + i as f64);
        }
        // 400 秒后锁定已过（100+7=107 触发，锁到 407）
        assert_eq!(authorize(&mut book, "pw", "pw", "c1", 408.0), AuthOutcome::Allow);
    }

    #[test]
    fn stale_window_resets_count() {
        let mut book = AuthFailBook::new();
        for i in 0..5 {
            let _ = authorize(&mut book, "pw", "bad", "c1", 100.0 + i as f64);
        }
        // 超出 60 秒窗口 → 重新计数，不锁定
        for i in 0..4 {
            let _ = authorize(&mut book, "pw", "bad", "c1", 200.0 + i as f64);
        }
        let state = book.state_of("c1").expect("应有状态");
        assert_eq!(state.count, 4, "窗口重置后重新计数");
    }

    #[test]
    fn prune_removes_only_stale_entries() {
        let mut book = AuthFailBook::new();
        book.record_failure("fresh", 100.0);
        let mut old = AuthFailState {
            count: 1,
            window_start: 0.0,
            lock_until: 0.0,
            last_failure: 0.0,
        };
        // last_failure 远早于 now - 2*window 且未锁定
        old.last_failure = 0.0;
        book.states.insert("stale".to_string(), old);
        book.prune(200.0);
        assert!(book.state_of("fresh").is_some());
        assert!(book.state_of("stale").is_none());
    }

    #[test]
    fn empty_configured_password_is_rejected_by_authorize() {
        let mut book = AuthFailBook::new();
        assert_eq!(
            authorize(&mut book, "", "anything", "c1", 0.0),
            AuthOutcome::Unauthorized
        );
    }
}
