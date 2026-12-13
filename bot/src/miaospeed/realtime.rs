//! 实时渲染（对应 Python `bot/miaospeed/publishing.py::RealtimeRenderer`）。
//!
//! 用户点开「实时渲染」后，每条进度帧都会：
//! 1. 取累加器的**当前快照**（`ResultAccumulator::snapshot`）；
//! 2. 用与最终出图相同的 `ResultCleaner` 清洗；
//! 3. 渲染成 PNG，并**就地替换**任务消息的图片（`edit_media`）。
//!
//! 与原版的差异：
//! - 原版在消息还不是图片时会「发新图 + 删旧消息 + 重绑会话 + 迁移连接键」；
//!   这里始终就地编辑（`edit_media`），消息 id 不变，因此不需要重绑/迁移。
//!   若消息不是图片（例如文本进度消息），`edit_media` 会失败，只记 debug 日志并跳过 ——
//!   下一帧会再试，不影响文本进度。
//! - 图片尺寸不满足 TG 要求时原版会回一条 `realtime5` 提示；这里同样只记日志。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

use super::client::MiaoSpeedClient;
use super::domain::BackendError;
use super::progress::RealtimeHook;
use super::publishing::{render_result_image, render_result_image_with_perf};
use super::service::ResultCleanHook;
use super::task_types::{TaskRequest, TaskResult};

/// 实时渲染器：持有发图所需的 Telegram 客户端与渲染资源。
pub struct ImageRealtimeHook {
    client: grammers_client::Client,
    config: Arc<KoiConfig>,
    lang: Arc<LanguagePack>,
    resources: PathBuf,
    cleaner: Arc<dyn ResultCleanHook>,
    chat_id: i64,
    message_id: i32,
    app_version: String,
    last_perf_log: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for ImageRealtimeHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageRealtimeHook")
            .field("chat_id", &self.chat_id)
            .field("message_id", &self.message_id)
            .finish_non_exhaustive()
    }
}

impl ImageRealtimeHook {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: grammers_client::Client,
        config: Arc<KoiConfig>,
        lang: Arc<LanguagePack>,
        resources: PathBuf,
        cleaner: Arc<dyn ResultCleanHook>,
        chat_id: i64,
        message_id: i32,
        app_version: impl Into<String>,
    ) -> Self {
        Self {
            client,
            config,
            lang,
            resources,
            cleaner,
            chat_id,
            message_id,
            app_version: app_version.into(),
            last_perf_log: Mutex::new(None),
        }
    }

    fn perf_log_due(&self) -> bool {
        let now = Instant::now();
        let mut last = self
            .last_perf_log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|previous| now.saturating_duration_since(previous) < Duration::from_secs(1)) {
            return false;
        }
        *last = Some(now);
        true
    }
}

impl RealtimeHook for ImageRealtimeHook {
    fn render<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        request: &'a TaskRequest,
        progress_text: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let snapshot = client.accumulator.snapshot();
            if snapshot.is_empty() {
                return Ok(());
            }
            // 与最终结果同一条清洗链：延迟加 `ms`、速度换算、每秒速度缩放。
            let sort = request.runtime.sort.clone();
            let ping_url = request
                .configs
                .as_ref()
                .map(|c| c.PingAddress.clone())
                .unwrap_or_default();
            let data = self.cleaner.clean(snapshot, sort.as_deref(), &ping_url);
            let result = TaskResult {
                data,
                ..TaskResult::default()
            };

            let req = request.clone();
            let config = Arc::clone(&self.config);
            let lang = Arc::clone(&self.lang);
            let resources = self.resources.clone();
            let version = self.app_version.clone();
            let log_perf = self.perf_log_due();
            let rendered = tokio::task::spawn_blocking(move || {
                if log_perf {
                    render_result_image_with_perf(
                        &req,
                        &result,
                        &config,
                        &lang,
                        &resources,
                        &version,
                        crate::perf::RenderSource::Realtime,
                    )
                } else {
                    render_result_image(&req, &result, &config, &lang, &resources, &version)
                }
            })
            .await
            .map_err(|e| BackendError::Connection(format!("实时渲染任务失败: {e}")))?
            .map_err(BackendError::Connection)?;

            let ops = crate::telegram::ops::TelegramOps::new(
                self.client.clone(),
                crate::telegram::resolve_parse_mode(&self.config),
            );
            ops.edit_photo(
                self.chat_id,
                self.message_id,
                rendered.bytes,
                "koipy-realtime.png",
                progress_text,
            )
            .await
            .map_err(|e| BackendError::Connection(format!("实时图编辑失败: {e}")))
        })
    }
}

/// 按任务构造实时渲染器（`None` 表示该任务不启用实时渲染）。
pub trait RealtimeFactory: Send + Sync {
    fn create(&self, request: &TaskRequest, chat_id: i64, message_id: i32) -> Option<Arc<dyn RealtimeHook>>;
}

/// 基于 grammers 客户端的实现（线上路径）。
pub struct TelegramRealtimeFactory {
    client: grammers_client::Client,
    config: Arc<KoiConfig>,
    lang: Arc<LanguagePack>,
    resources: PathBuf,
    cleaner: Arc<dyn ResultCleanHook>,
    app_version: String,
}

impl std::fmt::Debug for TelegramRealtimeFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramRealtimeFactory").finish_non_exhaustive()
    }
}

impl TelegramRealtimeFactory {
    pub fn new(
        client: grammers_client::Client,
        config: Arc<KoiConfig>,
        lang: Arc<LanguagePack>,
        resources: PathBuf,
        cleaner: Arc<dyn ResultCleanHook>,
        app_version: impl Into<String>,
    ) -> Self {
        Self {
            client,
            config,
            lang,
            resources,
            cleaner,
            app_version: app_version.into(),
        }
    }
}

impl RealtimeFactory for TelegramRealtimeFactory {
    fn create(&self, _request: &TaskRequest, chat_id: i64, message_id: i32) -> Option<Arc<dyn RealtimeHook>> {
        if chat_id == 0 || message_id == 0 {
            return None;
        }
        Some(Arc::new(ImageRealtimeHook::new(
            self.client.clone(),
            Arc::clone(&self.config),
            Arc::clone(&self.lang),
            self.resources.clone(),
            Arc::clone(&self.cleaner),
            chat_id,
            message_id,
            self.app_version.clone(),
        )))
    }
}
