//! Tracks active backend connections by task message.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::mpsc;

/// 单个连接的取消令牌。发送 `()` 即请求关闭。
pub type CancelSender = mpsc::UnboundedSender<()>;
pub type CancelReceiver = mpsc::UnboundedReceiver<()>;

#[derive(Debug, Clone)]
pub struct ConnectionRegistry {
    inner: Arc<Mutex<HashMap<String, Vec<CancelSender>>>>,
}

impl ConnectionRegistry {
    /// Returns the process-wide connection registry.
    pub fn global() -> &'static ConnectionRegistry {
        static GLOBAL: OnceLock<ConnectionRegistry> = OnceLock::new();
        GLOBAL.get_or_init(|| ConnectionRegistry {
            inner: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Opens a handle to the shared connection registry.
    pub fn new() -> Self {
        Self {
            inner: Arc::clone(&Self::global().inner),
        }
    }

    /// Creates a private connection registry.
    pub fn isolated() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Associates a backend connection with a task message.
    pub fn register(&self, key: &str, cancel: CancelSender) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entry(key.to_string()).or_default().push(cancel);
    }

    /// Removes a backend connection from the registry.
    fn unregister_connection(&self, cancel: &CancelSender) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut empty_keys = Vec::new();
        for (key, tokens) in guard.iter_mut() {
            tokens.retain(|t| !t.same_channel(cancel));
            if tokens.is_empty() {
                empty_keys.push(key.clone());
            }
        }
        for key in empty_keys {
            guard.remove(&key);
        }
    }

    /// Moves active connections to the replacement Telegram message.
    pub fn transfer(&self, source_key: &str, target_key: &str) {
        if source_key == target_key {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connections) = guard.remove(source_key) {
            guard.entry(target_key.to_string()).or_default().extend(connections);
        }
    }

    /// Requests cancellation of the task's active connections.
    pub fn stop(&self, key: &str, delay: u64) -> String {
        if delay > 0 {
            let registry = self.clone();
            let key = key.to_string();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                registry.stop_now(&key);
            });
            return "⏳测速任务正在取消......".to_string();
        }
        self.stop_now(key)
    }

    fn stop_now(&self, key: &str) -> String {
        let connections = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(key).unwrap_or_default()
        };
        if connections.is_empty() {
            return "❌无法找到对应的WebSocket连接".to_string();
        }
        let mut errors = Vec::new();
        for ws in &connections {
            // 关闭全部对端是 best-effort；发送失败视作连接已亡。
            if ws.send(()).is_err() {
                errors.push("connection already closed".to_string());
            }
        }
        errors.join("; ")
    }

    pub fn contains(&self, key: &str) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for ConnectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Unregisters a connection when dropped.
pub struct ConnectionGuard {
    registry: Arc<ConnectionRegistry>,
    cancel: CancelSender,
}

impl std::fmt::Debug for ConnectionGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionGuard").finish_non_exhaustive()
    }
}

impl ConnectionGuard {
    pub fn new(registry: Arc<ConnectionRegistry>, key: &str) -> (Self, CancelReceiver) {
        let (tx, rx) = mpsc::unbounded_channel();
        registry.register(key, tx.clone());
        (Self { registry, cancel: tx }, rx)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.registry.unregister_connection(&self.cancel);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn stop_with_no_connection_reports_missing() {
        let registry = ConnectionRegistry::isolated();
        let text = registry.stop("task-1", 0);
        assert_eq!(text, "❌无法找到对应的WebSocket连接");
    }

    #[test]
    fn stop_closes_tracked_connection() {
        let registry = Arc::new(ConnectionRegistry::isolated());
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "task-2");
        let text = registry.stop("task-2", 0);
        assert_eq!(text, "");
        assert!(cancel.try_recv().is_ok(), "stop 应触发取消令牌");
        assert!(registry.is_empty(), "guard drop 后应自动注销");
    }

    #[test]
    fn transfer_moves_connections() {
        let registry = Arc::new(ConnectionRegistry::isolated());
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "old");
        registry.transfer("old", "new");
        assert!(!registry.contains("old"));
        assert!(registry.contains("new"));
        assert!(registry.stop("new", 0).is_empty());
        assert!(cancel.try_recv().is_ok());
    }

    /// Checks that default registry handles share connections.
    #[test]
    fn new_shares_process_global_table() {
        let registry = Arc::new(ConnectionRegistry::new());
        let (_guard, mut cancel) = ConnectionGuard::new(registry.clone(), "shared-key");
        // 另取一个句柄，应能看到同一个连接。
        let other = ConnectionRegistry::new();
        assert!(other.contains("shared-key"), "两个 new() 句柄应共享同一张表");
        assert!(other.stop("shared-key", 0).is_empty());
        assert!(cancel.try_recv().is_ok());
        // 清理全局表，避免影响其它用例。
        registry.stop("shared-key", 0);
    }
}
