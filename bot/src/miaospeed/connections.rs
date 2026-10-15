//! 对应 Python `bot/miaospeed/connections.py`：活跃连接生命周期管理。
//!
//! Python 版持有 aiohttp ws 句柄并直接 `ws.close()`；Rust 侧传输连接由
//! 各自的接收任务独占，registry 改为持有「取消令牌」：`stop` 触发令牌，
//! 接收任务收到后以 GOING_AWAY 语义关闭连接并退出 —— 用户可见行为一致。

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
    /// 进程级共享注册表，对应 Python `bot/miaospeed/connections.py` 的模块级
    /// `connection_registry = ConnectionRegistry()`（`MS_CONN` 即它的连接表）。
    pub fn global() -> &'static ConnectionRegistry {
        static GLOBAL: OnceLock<ConnectionRegistry> = OnceLock::new();
        GLOBAL.get_or_init(|| ConnectionRegistry {
            inner: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// 新建注册表句柄。
    ///
    /// **与原版的有意差异**：原版 `ConnectionRegistry()` 构造一张独立的表，只有模块级
    /// `connection_registry` 才是单例；Rust 侧「连接注册点」（`telegram::run` 里的
    /// `install_task_executor`）与「停止点」（callback）不在同一模块、且注册点不可改，
    /// 因此这里让 `new()` 直接返回**共享单例**的句柄，保证「注册时的表 == 停止时的表」。
    /// 需要隔离表的场景（测试）用 [`Self::isolated`]。
    pub fn new() -> Self {
        Self {
            inner: Arc::clone(&Self::global().inner),
        }
    }

    /// 独立注册表，对应原版 `ConnectionRegistry()` 的隔离语义（仅测试使用）。
    pub fn isolated() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 对应 `register`：登记一个连接的取消令牌。
    pub fn register(&self, key: &str, cancel: CancelSender) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entry(key.to_string()).or_default().push(cancel);
    }

    /// 对应 `unregister_connection`：按令牌移除，不依赖 key。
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

    /// 对应 `transfer`：Telegram 替换了任务消息时整体搬移连接键。
    pub fn transfer(&self, source_key: &str, target_key: &str) {
        if source_key == target_key {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connections) = guard.remove(source_key) {
            guard.entry(target_key.to_string()).or_default().extend(connections);
        }
    }

    /// 对应 `stop`：关闭 key 下全部连接（尽力而为），返回错误文案。
    ///
    /// `delay > 0` 时不立即关闭，只返回「正在取消」文案（原版起后台任务）。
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

/// 对应 `track` 的 asynccontextmanager：Drop 时自动按令牌注销。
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

    /// `new()` 返回共享单例句柄：不同 `new()` 实例看到同一张表（对应原版模块级
    /// `connection_registry` 被注册点与停止点共用）。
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
