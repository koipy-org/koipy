//! 对应 Python `bot/init/background.py`：后台任务的引用保持与退出清理。
//!
//! 原版 `BackgroundTaskManager` 做三件事：
//! 1. `create` 启动一个协程任务并**持有引用**（否则 asyncio 可能提前回收）；
//! 2. 任务结束时通过 done-callback 从集合中移除，并记录未捕获异常；
//! 3. `cancel_all` 在退出时取消全部任务并等待其结束。
//!
//! Rust/tokio 侧 spawned task 由 runtime 持有、不会提前回收，因此「引用保持」不是
//! 缺口；但「统一登记 + 退出前取消并等待 + 异常记日志」仍需一个显式管理器，
//! 否则 `tokio::spawn` 的 `JoinHandle` 被丢弃后无法在退出时干净收尾。
//!
//! 用法：在生命周期装配处（`telegram::run` / `app::main`）创建一个实例，
//! 用 [`BackgroundTaskManager::create`] 托管后台循环，退出时 `await cancel_all()`。

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::FutureExt as _;
use tokio::task::JoinHandle;
use tracing::error;

/// 一个被托管的后台任务。
#[derive(Debug)]
struct ManagedTask {
    id: u64,
    name: Option<String>,
    handle: JoinHandle<()>,
}

impl ManagedTask {
    fn label(&self) -> &str {
        self.name.as_deref().unwrap_or("<unnamed>")
    }
}

/// 对应 `BackgroundTaskManager`。
#[derive(Debug, Default)]
pub struct BackgroundTaskManager {
    tasks: Mutex<Vec<ManagedTask>>,
    next_id: AtomicU64,
}

impl BackgroundTaskManager {
    /// 新建一个空管理器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 对应 `create`：托管一个后台 future，返回其自增 ID。
    ///
    /// 与原版一样，`name` 仅用于日志（原版传给 `loop.create_task(..., name=...)`）。
    pub fn create<F>(&self, name: Option<&str>, future: F) -> u64
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = tokio::spawn(future);
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).push(ManagedTask {
            id,
            name: name.map(str::to_string),
            handle,
        });
        id
    }

    /// 当前仍在托管的任务数（不含已结束但尚未收割的）。
    pub fn len(&self) -> usize {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 是否没有在管任务。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 对应 `_on_task_done` 的「从集合移除 + 记录异常」部分：收割已结束的任务。
    ///
    /// 返回本次收割的数量。任务若以 panic 结束，会记一条错误日志但**不向上传播**
    /// （对应原版 `except Exception: logger.exception(...)`）。
    pub fn reap_finished(&self) -> usize {
        let mut guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let mut reaped = 0;
        let mut index = 0;
        while index < guard.len() {
            if guard[index].handle.is_finished() {
                let task = guard.remove(index);
                let label = task.label().to_string();
                // `is_finished()` 为真 => poll 必定 Ready，`now_or_never` 不会返回 None。
                if let Some(Err(err)) = task.handle.now_or_never() {
                    error!(task_id = task.id, task = %label, error = %err, "后台任务异常退出");
                }
                reaped += 1;
            } else {
                index += 1;
            }
        }
        reaped
    }

    /// 对应 `cancel_all`：取消全部在管任务并等待其结束，然后清空集合。
    ///
    /// 正常取消（`is_cancelled`）不记日志；panic 记错误日志。
    pub async fn cancel_all(&self) {
        let tasks = {
            let mut guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for task in &tasks {
            task.handle.abort();
        }
        for task in tasks {
            let label = task.label().to_string();
            let task_id = task.id;
            match task.handle.await {
                Ok(()) => {}
                Err(err) if err.is_cancelled() => {}
                Err(err) => error!(task_id, task = %label, error = %err, "后台任务异常退出"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn create_tracks_and_reaps_finished_task() {
        let manager = BackgroundTaskManager::new();
        assert!(manager.is_empty());

        manager.create(Some("quick"), async {});
        assert_eq!(manager.len(), 1);

        // 让任务跑完
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(manager.reap_finished(), 1);
        assert!(manager.is_empty());
    }

    #[tokio::test]
    async fn reaping_a_panicking_task_does_not_propagate() {
        let manager = BackgroundTaskManager::new();
        manager.create(Some("boom"), async { panic!("任务内部 panic") });
        // 等任务真正结束（panic 后 JoinHandle.is_finished 才为真）
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        // 收割不应 panic，返回 1
        assert_eq!(manager.reap_finished(), 1);
        assert!(manager.is_empty());
    }

    #[tokio::test]
    async fn cancel_all_aborts_pending_task_and_clears() {
        let manager = BackgroundTaskManager::new();
        let (_tx, rx) = oneshot::channel::<()>();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);

        // 任务会一直等信号；被 abort 时永远收不到，结束后 finished 仍为 false。
        manager.create(Some("pending"), async move {
            let _ = rx.await;
            flag.store(true, Ordering::SeqCst);
        });
        assert_eq!(manager.len(), 1);

        manager.cancel_all().await;
        assert!(manager.is_empty(), "cancel_all 后应清空");
        assert!(!finished.load(Ordering::SeqCst), "被取消的任务不应完成主体");
    }

    #[tokio::test]
    async fn cancel_all_awaits_already_finished_task() {
        let manager = BackgroundTaskManager::new();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        manager.create(Some("done"), async move {
            flag.store(true, Ordering::SeqCst);
        });
        // 先让任务真正跑完，再取消：cancel_all 仍应能等到它并正常收尾。
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        manager.cancel_all().await;
        assert!(ran.load(Ordering::SeqCst));
        assert!(manager.is_empty());
    }

    #[tokio::test]
    async fn multiple_tasks_are_all_tracked() {
        let manager = BackgroundTaskManager::new();
        for _ in 0..3 {
            manager.create(Some("loop"), async {});
        }
        assert_eq!(manager.len(), 3);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(manager.reap_finished(), 3);
    }
}
