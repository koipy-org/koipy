use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use koipy_core::config::{KoiConfig, ReloadHook, ReloadHooks};
use koipy_core::localization::LanguagePack;

use crate::cron::CronHub;
use crate::query::SelectionCache;

/// 进程级共享状态。
///
/// 设计取舍：配置以「不可变快照」形式共享（`Arc<KoiConfig>`），
/// 命令处理期间拿到的是一个不会中途变化的副本 —— 避免原版那种
/// 「handler 读配置时另一处正在原地改写」的竞态。
pub struct AppState {
    config: RwLock<Arc<KoiConfig>>,
    language: RwLock<Arc<LanguagePack>>,
    reload_hooks: ReloadHooks,
    /// 配置文件路径（对应原版 `CONFIG_PATH`），`/set` `/grant` `/rule` 等落盘指令依赖它。
    config_path: RwLock<Option<PathBuf>>,
    /// 数据目录（`logs/`、`results/` 的查找起点，对应原版 `HOME_DIR`）。
    data_dir: RwLock<Option<PathBuf>>,
    /// 资源目录（语言包查找起点，对应原版 `RES_DIR`）。
    resources_dir: RwLock<Option<PathBuf>>,
    /// bot 自己的用户名（对应原版 `app.me.username`）。邀请深链
    /// `https://t.me/<username>?start=...` 需要它；登录成功后由 telegram 层写入。
    bot_username: RwLock<String>,
    bot_usernames: RwLock<Arc<[String]>>,
    /// bot 自己的 user id（判断「群组里回复 bot 的消息」）。
    bot_id: RwLock<Option<i64>>,
    /// cron 队列与计数器（TG-05 消息生命周期）。
    cron_hub: Arc<CronHub>,
    /// 任务执行器（MS-03/04 接入后的 `/test` 系指令委托目标）。
    task_executor: RwLock<Option<Arc<dyn crate::command::impls::task::TaskExecutor>>>,
    /// 「等待用户下一条消息」的通道（对应原版 `bot/utils/utils.py::receiver`）。
    ///
    /// 配置浏览的「修改配置」页（`curd.set_cfg_page`）用它拿到用户输入的新值。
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

    /// 登记一个「等待下一条消息」的通道（对应原版 `receiver[chat_id] = asyncio.Queue()`）。
    pub fn register_pending_input(&self, chat_id: i64) -> tokio::sync::oneshot::Receiver<String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending_input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(chat_id, tx);
        rx
    }

    /// 注销等待通道（对应原版 `del receiver[chat_id]`）。
    pub fn clear_pending_input(&self, chat_id: i64) {
        self.pending_input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&chat_id);
    }

    /// 把一条消息投递给等待中的接收者（对应原版 `q.put(value)`）。
    ///
    /// 返回 `true` 表示该消息被「等待输入」消费，调用方不应再按指令处理。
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

    /// 记录资源目录（对应原版 `RES_DIR`）。启动时由入口调用。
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

    /// 登记任务执行器（MS-03/04 启动时调用一次）。
    pub fn set_task_executor(&self, executor: Arc<dyn crate::command::impls::task::TaskExecutor>) {
        *self
            .task_executor
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(executor);
    }

    pub fn task_executor(&self) -> Option<Arc<dyn crate::command::impls::task::TaskExecutor>> {
        self.task_executor
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 按钮选择状态（原版 `ACCEPT_CACHE[msg_key]`）。
    ///
    /// 与原版一致：这是**进程级全局**缓存（[`crate::cache::PROCESS_CACHES::accept`]），
    /// 不随 `AppState` 实例隔离 —— 同一 `chat:msg` 键在不同实例间共享。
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

    /// 记录配置文件路径（对应原版 `CONFIG_PATH`）。启动时由入口调用。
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

    /// 记录数据目录（对应原版 `HOME_DIR`）。启动时由入口调用。
    pub fn set_data_dir(&self, dir: PathBuf) {
        *self.data_dir.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dir);
    }

    pub fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 把「已修改的配置」落盘并重载，对应原版 `CONFIG.apply_patch(...)` 之后
    /// 的 `CONFIG.reload(CONFIG_PATH)`（issave=True：先保存、再从文件读回、再通知钩子）。
    ///
    /// 没有 `config_path`（例如测试或环境变量启动）时退化为纯内存替换。
    /// 落盘或读回失败时返回 `Err`，当前内存配置保持不变（对齐原版 reload 失败返回 False）。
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

    /// 注册一个「配置已重载」钩子，对应原版 `ConfigManager.add_reload_hook`。
    ///
    /// 长生命周期资源（监听器、连接池……）用它在配置被替换后跟上新配置。
    pub fn on_reload(&self, hook: ReloadHook) {
        self.reload_hooks.add(hook);
    }

    pub fn reload_hook_count(&self) -> usize {
        self.reload_hooks.len()
    }

    /// 整体替换配置快照，对应原版 `reload` 的可观测效果。
    ///
    /// 替换完成后依次运行重载钩子；钩子失败只记日志，不影响调用方。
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

/// 加载语言包：以内置的 zh-CN 为基底，再把配置选中的语言覆盖上去。
///
/// 对应原版 `SystemCFG.load_tr_config` + `refresh_lang` 的「逐字段覆盖」语义。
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
