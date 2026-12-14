//! Notifies registered listeners when configuration changes.

use std::sync::{Arc, RwLock};

/// 一个重载钩子。返回 `Err` 表示该钩子失败（不会中断其它钩子）。
pub type ReloadHook = Arc<dyn Fn() -> crate::Result<()> + Send + Sync>;

/// 重载钩子注册表。可廉价克隆，克隆共享同一份注册表。
#[derive(Clone, Default)]
pub struct ReloadHooks {
    hooks: Arc<RwLock<Vec<ReloadHook>>>,
}

impl std::fmt::Debug for ReloadHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReloadHooks").field("count", &self.len()).finish()
    }
}

impl ReloadHooks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a configuration change listener.
    pub fn add(&self, hook: ReloadHook) {
        let mut guard = self.write();
        if guard.iter().any(|existing| Arc::ptr_eq(existing, &hook)) {
            return;
        }
        guard.push(hook);
    }

    /// Invokes the registered configuration listeners.
    pub fn notify(&self) {
        // 先克隆快照，避免钩子在执行期间注册新钩子造成死锁或漏跑。
        let hooks: Vec<ReloadHook> = self.read().clone();
        for hook in hooks {
            if let Err(error) = hook() {
                tracing::error!(%error, "配置重载钩子执行失败");
            }
        }
    }

    pub fn len(&self) -> usize {
        self.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<ReloadHook>> {
        self.hooks.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Vec<ReloadHook>> {
        self.hooks.write().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn hooks_run_in_registration_order() {
        let hooks = ReloadHooks::new();
        let order = Arc::new(RwLock::new(Vec::<u8>::new()));
        for tag in [1u8, 2, 3] {
            let order = Arc::clone(&order);
            hooks.add(Arc::new(move || {
                order.write().unwrap_or_else(|p| p.into_inner()).push(tag);
                Ok(())
            }));
        }
        assert_eq!(hooks.len(), 3);
        hooks.notify();
        assert_eq!(*order.read().unwrap_or_else(|p| p.into_inner()), vec![1, 2, 3]);
    }

    #[test]
    fn a_failing_hook_does_not_stop_the_others() {
        let hooks = ReloadHooks::new();
        let ran = Arc::new(AtomicUsize::new(0));

        let first = Arc::clone(&ran);
        hooks.add(Arc::new(move || {
            first.fetch_add(1, Ordering::SeqCst);
            Err(crate::Error::Config("钩子故意失败".to_string()))
        }));
        let second = Arc::clone(&ran);
        hooks.add(Arc::new(move || {
            second.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));

        hooks.notify();
        assert_eq!(ran.load(Ordering::SeqCst), 2, "失败钩子之后注册的钩子仍须运行");
    }

    #[test]
    fn the_same_arc_is_registered_once() {
        let hooks = ReloadHooks::new();
        let hook: ReloadHook = Arc::new(|| Ok(()));
        hooks.add(Arc::clone(&hook));
        hooks.add(hook);
        assert_eq!(hooks.len(), 1);
    }

    #[test]
    fn clones_share_one_registry() {
        let hooks = ReloadHooks::new();
        let clone = hooks.clone();
        clone.add(Arc::new(|| Ok(())));
        assert_eq!(hooks.len(), 1);
        assert!(!hooks.is_empty());
    }
}
