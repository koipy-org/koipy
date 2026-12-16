use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use koipy_core::config::{KoiConfig, ReloadHook, ReloadHooks};
use koipy_core::localization::LanguagePack;

use crate::cron::CronHub;
use crate::query::SelectionCache;

type Executor = Arc<dyn crate::command::impls::task::TaskExecutor>;
type ExecutorFactory = Arc<dyn Fn(&AppState, Arc<KoiConfig>) -> Executor + Send + Sync>;

/// Shares runtime configuration and bot services across handlers.
pub struct AppState {
    config: RwLock<Arc<KoiConfig>>,
    language: RwLock<Arc<LanguagePack>>,
    reload_hooks: ReloadHooks,
    /// Path used to save and reload configuration.
    config_path: RwLock<Option<PathBuf>>,
    /// Base directory for runtime data.
    data_dir: RwLock<Option<PathBuf>>,
    /// Directory containing bundled resources.
    resources_dir: RwLock<Option<PathBuf>>,
    /// Bot username used when matching command mentions.
    bot_username: RwLock<String>,
    bot_usernames: RwLock<Arc<[String]>>,
    /// bot 自己的 user id（判断「群组里回复 bot 的消息」）。
    bot_id: RwLock<Option<i64>>,
    /// Shared queues for scheduled message operations.
    cron_hub: Arc<CronHub>,
    /// Executor for submitted test tasks.
    task_executor: RwLock<Option<ExecutorFactory>>,
    /// Pending text input requests from interactive handlers.
    pending_input: Mutex<HashMap<i64, tokio::sync::oneshot::Sender<String>>>,
    started_at: Instant,
    started_wall: std::time::SystemTime,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("uptime", &self.uptime())
            .field("reload_hooks", &self.reload_hooks.len())
            .finish_non_exhaustive()
    }
}

impl AppState {
    pub fn new(config: KoiConfig, language: LanguagePack) -> Self {
        Self {
            config: RwLock::new(Arc::new(config)),
            language: RwLock::new(Arc::new(language)),
            reload_hooks: ReloadHooks::new(),
            config_path: RwLock::new(None),
            data_dir: RwLock::new(None),
            resources_dir: RwLock::new(None),
            bot_username: RwLock::new(String::new()),
            bot_usernames: RwLock::new(Arc::from([])),
            bot_id: RwLock::new(None),
            cron_hub: Arc::new(CronHub::default()),
            task_executor: RwLock::new(None),
            pending_input: Mutex::new(HashMap::new()),
            started_at: Instant::now(),
            started_wall: std::time::SystemTime::now(),
        }
    }

    /// Registers a handler waiting for user input.
    pub fn register_pending_input(&self, chat_id: i64) -> Option<tokio::sync::oneshot::Receiver<String>> {
        let mut inputs = self.pending_input.lock().unwrap_or_else(|e| e.into_inner());
        if inputs.get(&chat_id).is_some_and(|tx| !tx.is_closed()) {
            return None;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        inputs.insert(chat_id, tx);
        Some(rx)
    }

    /// Remove only abandoned receivers so a new prompt cannot be cancelled.
    pub fn clear_pending_input(&self, chat_id: i64) {
        let mut inputs = self.pending_input.lock().unwrap_or_else(|e| e.into_inner());
        if inputs.get(&chat_id).is_some_and(|tx| tx.is_closed()) {
            inputs.remove(&chat_id);
        }
    }

    /// Forwards an incoming message to a waiting handler.
    pub fn deliver_pending_input(&self, chat_id: i64, text: String) -> bool {
        let sender = self
            .pending_input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&chat_id);
        match sender {
            Some(tx) => tx.send(text).is_ok(),
            None => false,
        }
    }

    /// Sets the directory used to locate bundled resources.
    pub fn set_resources_dir(&self, dir: PathBuf) {
        *self
            .resources_dir
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dir);
    }

    /// bot 自己的用户名（邀请深链用）；未登录前为空串。
    pub fn bot_username(&self) -> String {
        self.bot_username
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// bot 自己的 user id；未登录前为 `None`。
    pub fn bot_id(&self) -> Option<i64> {
        *self.bot_id.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn default_invoker(&self) -> String {
        self.bot_id().map(|id| id.to_string()).unwrap_or_default()
    }

    pub fn set_bot_id(&self, id: i64) {
        *self.bot_id.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(id);
    }

    pub fn bot_usernames(&self) -> Arc<[String]> {
        self.bot_usernames.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_bot_usernames(&self, usernames: Arc<[String]>) {
        *self.bot_usernames.write().unwrap_or_else(|e| e.into_inner()) = usernames;
    }

    pub fn set_bot_username(&self, username: impl Into<String>) {
        *self
            .bot_username
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = username.into();
    }

    pub fn resources_dir(&self) -> Option<PathBuf> {
        self.resources_dir
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// cron 队列与计数器。
    pub fn cron_hub(&self) -> Arc<CronHub> {
        Arc::clone(&self.cron_hub)
    }

    /// Installs the executor for task submissions.
    pub fn set_task_executor(&self, executor: Executor) {
        self.set_task_executor_factory(Arc::new(move |_, _| executor.clone()));
    }

    pub(crate) fn set_task_executor_factory(&self, factory: ExecutorFactory) {
        *self.task_executor.write().unwrap_or_else(|e| e.into_inner()) = Some(factory);
    }

    pub fn has_task_executor(&self) -> bool {
        self.task_executor.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub fn task_executor(&self) -> Option<Executor> {
        self.task_executor_for(self.config())
    }

    pub fn task_executor_for(&self, config: Arc<KoiConfig>) -> Option<Executor> {
        let factory = self.task_executor.read().unwrap_or_else(|e| e.into_inner()).clone()?;
        Some(factory(self, config))
    }

    /// Accesses cached keyboard selections.
    pub fn selection_cache(&self, key: &str) -> Option<SelectionCache> {
        let caches = crate::cache::PROCESS_CACHES
            .accept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        caches.get(&key.to_string()).cloned()
    }

    pub fn set_selection_cache(&self, key: &str, cache: SelectionCache) {
        let mut caches = crate::cache::PROCESS_CACHES
            .accept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        caches.insert(key.to_string(), cache);
    }

    pub fn remove_selection_cache(&self, key: &str) {
        let mut caches = crate::cache::PROCESS_CACHES
            .accept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        caches.remove(&key.to_string());
    }

    /// Sets the configuration file path.
    pub fn set_config_path(&self, path: PathBuf) {
        *self
            .config_path
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path);
    }

    pub fn config_path(&self) -> Option<PathBuf> {
        self.config_path
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Sets the runtime data directory.
    pub fn set_data_dir(&self, dir: PathBuf) {
        *self.data_dir.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dir);
    }

    pub fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Saves and reloads configuration when a file is available and notifies listeners.
    pub fn commit_config(&self, next: KoiConfig) -> koipy_core::Result<()> {
        match self.config_path() {
            Some(path) => {
                next.save(&path)?;
                let reloaded = koipy_core::config::load_file(&path)?;
                self.replace_config(reloaded.config);
            }
            None => self.replace_config(next),
        }
        Ok(())
    }

    /// 当前配置快照。调用方持有 `Arc`，期间配置不会被改写。
    pub fn config(&self) -> Arc<KoiConfig> {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn language(&self) -> Arc<LanguagePack> {
        self.language
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Registers a configuration reload listener.
    pub fn on_reload(&self, hook: ReloadHook) {
        self.reload_hooks.add(hook);
    }

    pub fn reload_hook_count(&self) -> usize {
        self.reload_hooks.len()
    }

    /// Replaces the active configuration snapshot.
    pub fn replace_config(&self, config: KoiConfig) {
        {
            let mut guard = self.config.write().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Arc::new(config);
        }
        self.reload_hooks.notify();
    }

    pub fn replace_language(&self, language: LanguagePack) {
        let mut guard = self.language.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Arc::new(language);
    }

    pub fn uptime(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn started_at(&self) -> std::time::SystemTime {
        self.started_wall
    }

    /// 启动时间的人类可读形式（本地时区）。
    pub fn started_at_local(&self) -> String {
        let datetime: chrono::DateTime<chrono::Local> = self.started_wall.into();
        datetime.format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

/// Loads the requested language pack.
pub fn load_language(config: &KoiConfig, base_dir: &Path) -> LanguagePack {
    let mut pack = builtin_language();

    let lang = config.translation.lang.as_str();
    let Some(relative) = config.translation.resources.get(lang) else {
        return pack;
    };

    let path = {
        let candidate = Path::new(relative);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            base_dir.join(candidate)
        }
    };

    match LanguagePack::from_yaml_file(&path) {
        Ok(overlay) => pack.merge_over(&overlay),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "语言包加载失败，回退到内置 zh-CN");
        }
    }
    pack
}

/// 内置的简体中文语言包（编译期嵌入，保证任何情况下都有文案可用）。
pub fn builtin_language() -> LanguagePack {
    LanguagePack::from_yaml_str(include_str!("../../resources/localization/zh-CN.yml")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    fn state() -> AppState {
        AppState::new(KoiConfig::default(), builtin_language())
    }

    #[test]
    fn pending_input_is_exclusive_and_isolated() {
        let app = state();
        let Some(mut rx) = app.register_pending_input(7) else {
            panic!("missing receiver")
        };
        assert!(app.register_pending_input(7).is_none());
        app.clear_pending_input(7);
        assert!(!app.deliver_pending_input(8, "other".into()));
        assert!(app.deliver_pending_input(7, "private".into()));
        assert_eq!(rx.try_recv().ok().as_deref(), Some("private"));
        assert!(app.register_pending_input(7).is_some());
    }

    #[test]
    fn config_snapshot_is_stable_across_replacement() {
        let state = state();
        let first = state.config();
        assert_eq!(first.log_level, "INFO");

        let updated = KoiConfig {
            log_level: "DEBUG".to_string(),
            ..KoiConfig::default()
        };
        state.replace_config(updated);

        assert_eq!(first.log_level, "INFO", "旧快照必须保持不变");
        assert_eq!(state.config().log_level, "DEBUG");
    }

    #[test]
    fn builtin_language_has_real_strings() {
        let pack = builtin_language();
        assert!(pack.len() > 400);
        assert_eq!(pack.get("help_title"), Some("节点测试BOT，可用指令如下："));
    }

    #[test]
    fn load_language_falls_back_to_builtin_when_resource_missing() {
        let mut config = KoiConfig::default();
        config.translation.lang = "nope".to_string();
        let pack = load_language(&config, Path::new("/definitely/not/here"));
        assert_eq!(pack.get("help_title"), Some("节点测试BOT，可用指令如下："));
    }

    #[test]
    fn load_language_overlays_the_selected_resource() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let config = KoiConfig::default();
        assert_eq!(config.translation.lang, "zh_CN");
        let pack = load_language(&config, &base);
        assert_eq!(pack.get("Export_NodeName"), Some("节点名称"));
    }

    #[test]
    fn replace_config_notifies_reload_hooks() {
        let state = state();
        let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let counter = Arc::clone(&fired);
        state.on_reload(Arc::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }));
        assert_eq!(state.reload_hook_count(), 1);

        state.replace_config(KoiConfig::default());
        assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failing_reload_hook_does_not_panic_the_replacement() {
        let state = state();
        state.on_reload(Arc::new(|| Err(koipy_core::Error::Config("故意失败".to_string()))));
        // 不应 panic，也不应影响配置替换的结果。
        state.replace_config(KoiConfig {
            log_level: "DEBUG".to_string(),
            ..KoiConfig::default()
        });
        assert_eq!(state.config().log_level, "DEBUG");
    }

    #[test]
    fn uptime_starts_near_zero() {
        let state = state();
        assert!(state.uptime() < Duration::from_secs(5));
        assert!(!state.started_at_local().is_empty());
    }
}
