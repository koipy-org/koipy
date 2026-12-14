//! Resolves active connections and stops tasks from Telegram callbacks.

use koipy_core::localization::LanguagePack;

use crate::miaospeed::ConnectionRegistry;

/// Finds the connection key for a chat message.
pub fn resolve_chat_conn_key(chat_id: i64, message_id: i64, resolved_task_id: Option<&str>) -> String {
    match resolved_task_id {
        Some(task_id) => task_id.to_string(),
        None => format!("{chat_id}:{message_id}"),
    }
}

/// Finds the connection key for an inline message.
pub fn resolve_inline_conn_key(resolved_task_id: Option<&str>) -> Option<String> {
    resolved_task_id.map(str::to_string)
}

/// Resolves the active connection key for a task.
pub fn connection_key(task_id: Option<&str>, chat_id: i64, message_id: i64) -> String {
    match task_id {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => format!("{chat_id}:{message_id}"),
    }
}

/// 一次「停止测速」的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopOutcome {
    /// Status text returned to the user.
    pub status: String,
    /// 是否命中了活跃连接并触发了取消。
    pub cancelled: bool,
    /// Indicates whether cancellation was scheduled.
    pub scheduled: bool,
}

/// Requests cancellation for the selected task.
pub fn stop_task(conn_key: &str, lang: &LanguagePack) -> StopOutcome {
    let registry = ConnectionRegistry::global();
    if registry.contains(conn_key) {
        let status = registry.stop(conn_key, 0);
        StopOutcome {
            status,
            cancelled: true,
            scheduled: false,
        }
    } else {
        let status = registry.stop(conn_key, 10);
        let status = if status.is_empty() {
            lang.get_or("ws_conn_err8", "⏳测速任务正在取消......").to_string()
        } else {
            status
        };
        StopOutcome {
            status,
            cancelled: false,
            scheduled: true,
        }
    }
}

/// Stops the task associated with a Telegram message.
pub fn stop_task_for_message(
    chat_id: i64,
    message_id: i64,
    resolved_task_id: Option<&str>,
    lang: &LanguagePack,
) -> StopOutcome {
    let registry = ConnectionRegistry::global();
    let mut keys: Vec<String> = Vec::new();
    if let Some(task_id) = resolved_task_id.filter(|id| !id.is_empty()) {
        keys.push(task_id.to_string());
    }
    let fallback = format!("{chat_id}:{message_id}");
    if !keys.iter().any(|k| k == &fallback) {
        keys.push(fallback);
    }

    for key in &keys {
        if registry.contains(key) {
            return StopOutcome {
                status: registry.stop(key, 0),
                cancelled: true,
                scheduled: false,
            };
        }
    }
    // 全部未命中：延迟 10 秒后对全部候选键再尝试一次。
    for key in &keys {
        registry.stop(key, 10);
    }
    let status = lang.get_or("ws_conn_err8", "⏳测速任务正在取消......").to_string();
    StopOutcome {
        status,
        cancelled: false,
        scheduled: true,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn chat_conn_key_prefers_task_id() {
        assert_eq!(resolve_chat_conn_key(100, 7, Some("task-abc")), "task-abc");
    }

    #[test]
    fn chat_conn_key_falls_back_to_chat_colon_message() {
        assert_eq!(resolve_chat_conn_key(100, 7, None), "100:7");
    }

    #[test]
    fn inline_conn_key_is_none_without_session() {
        assert_eq!(resolve_inline_conn_key(None), None);
        assert_eq!(resolve_inline_conn_key(Some("t1")), Some("t1".to_string()));
    }

    /// 注册键与停止键必须一致：无 taskID 时两者都回退到 `chat:id`。
    #[test]
    fn register_and_stop_keys_agree_without_task_id() {
        let register = connection_key(None, 100, 7);
        let stop = resolve_chat_conn_key(100, 7, None);
        assert_eq!(register, stop);
        assert_eq!(register, "100:7");
    }

    #[test]
    fn register_and_stop_keys_agree_with_task_id() {
        let register = connection_key(Some("t-9"), 100, 7);
        let stop = resolve_chat_conn_key(100, 7, Some("t-9"));
        assert_eq!(register, stop);
        assert_eq!(register, "t-9");
    }

    #[test]
    fn empty_task_id_falls_back_like_python_truthiness() {
        assert_eq!(connection_key(Some(""), 1, 2), "1:2");
    }

    // ---- stop_task（连接取消） ----

    use crate::miaospeed::{ConnectionGuard, ConnectionRegistry};
    use crate::state::builtin_language;
    use std::sync::Arc;

    #[tokio::test]
    async fn stop_task_missing_key_schedules_delayed_cancel() {
        let lang = builtin_language();
        let outcome = stop_task("no-such-conn-key", &lang);
        assert!(!outcome.cancelled);
        assert!(outcome.scheduled);
        assert_eq!(outcome.status, "⏳测速任务正在取消......");
    }

    #[tokio::test]
    async fn stop_task_hits_registered_connection_and_cancels() {
        let lang = builtin_language();
        let registry = Arc::new(ConnectionRegistry::new());
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "ss-hit-key");
        assert!(registry.contains("ss-hit-key"));

        let outcome = stop_task("ss-hit-key", &lang);
        assert!(outcome.cancelled);
        assert!(!outcome.scheduled);
        assert!(outcome.status.is_empty(), "成功关闭应为空串: {}", outcome.status);
        assert!(cancel.try_recv().is_ok(), "应触发取消令牌");
        // 已从表中移除。
        assert!(!registry.contains("ss-hit-key"));
    }

    #[tokio::test]
    async fn stop_task_for_message_prefers_resolved_task_id() {
        let lang = builtin_language();
        let registry = Arc::new(ConnectionRegistry::new());
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "task-xyz");

        // 会话已解析出 task_id → 命中 task_id 键。
        let outcome = stop_task_for_message(100, 7, Some("task-xyz"), &lang);
        assert!(outcome.cancelled);
        assert!(cancel.try_recv().is_ok());
        assert!(!registry.contains("task-xyz"));
    }

    #[tokio::test]
    async fn stop_task_for_message_falls_back_to_chat_key() {
        let lang = builtin_language();
        let registry = Arc::new(ConnectionRegistry::new());
        // 无 taskID 时连接注册在 `chat:id` 回退键上。
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "100:7");

        let outcome = stop_task_for_message(100, 7, None, &lang);
        assert!(outcome.cancelled, "应命中回退键 100:7");
        assert!(cancel.try_recv().is_ok());
    }
}
