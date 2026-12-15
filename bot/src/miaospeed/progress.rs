//! Schedules backend runs and publishes task progress.

use std::sync::Arc;
use std::time::Instant;

use futures_util::future::BoxFuture;
use tokio::sync::Mutex;

use crate::query::InlineButton;

use super::client::MiaoSpeedClient;
use super::domain::BackendError;
use super::results::ResultKeys;
use super::task_types::TaskRequest;

use koipy_core::miaospeed::SlaveResponse;

/// Current execution status of one backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendStatus {
    Pending,
    Running,
    Failed,
    Finished,
}

/// Tracks progress and completion for one backend.
#[derive(Debug, Clone)]
pub struct BackendProgressState {
    pub backend_id: String,
    pub comment: String,
    pub total: usize,
    pub current: usize,
    pub queuing: i64,
    pub status: BackendStatus,
    pub error: String,
}

impl BackendProgressState {
    pub fn new(backend_id: impl Into<String>, comment: impl Into<String>, total: usize) -> Self {
        Self {
            backend_id: backend_id.into(),
            comment: comment.into(),
            total,
            current: 0,
            queuing: 0,
            status: BackendStatus::Pending,
            error: String::new(),
        }
    }
}

/// Localized labels for progress messages.
pub trait ProgressLang: Send + Sync {
    fn get(&self, key: &str) -> String;
}

impl ProgressLang for koipy_core::localization::LanguagePack {
    fn get(&self, key: &str) -> String {
        koipy_core::localization::LanguagePack::get_or(self, key, "").to_string()
    }
}

/// Formats completion as a progress bar.
pub fn progress_bar(current: usize, total: usize, lang: &dyn ProgressLang) -> (String, f64) {
    let percentage = if total == 0 {
        0.0
    } else {
        (current as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
    };
    let filled = ((percentage / 5.0) as usize).min(20);
    let empty = 20 - filled;
    let bar = format!(
        "{}{}{}{}",
        lang.get("KoiConfig_bot_bleft"),
        lang.get("KoiConfig_bot_bar").repeat(filled),
        lang.get("KoiConfig_bot_bspace").repeat(empty),
        lang.get("KoiConfig_bot_bright"),
    );
    (bar, percentage)
}

/// Formats a progress update for one backend.
pub fn format_single_progress(
    core_label: i32,
    current: usize,
    total: usize,
    queuing: i64,
    backend_comment: &str,
    lang: &dyn ProgressLang,
) -> String {
    let default_label = "未知测试进行中".to_string();
    let test_text = match core_label {
        1 => lang.get("progress_1"),
        2 => lang.get("progress_2"),
        3 => lang.get("progress_3"),
        _ => default_label,
    };
    let (bar, percentage) = progress_bar(current, total, lang);
    let queue_text = if queuing > 0 {
        format!("{} `{}`\n\n", lang.get("progress_5"), queuing)
    } else {
        String::new()
    };
    let display_current = current.min(total);
    format!(
        "{}{}\n{}\n{}{}\n\n{}\n{:.2}%     [{}/{}]",
        lang.get("progress_4"),
        backend_comment,
        test_text,
        queue_text,
        bar,
        lang.get("progress_6"),
        percentage,
        display_current,
        total
    )
}

/// Selects the display label for the current test.
pub fn task_core_label(request: &TaskRequest) -> i32 {
    if request.contain_speed() {
        1
    } else if request.contain_geo() {
        2
    } else {
        3
    }
}

/// Divides the realtime rendering allowance among backends.
pub fn realtime_limit(backend_count: usize, base_limit: usize) -> usize {
    if backend_count <= 1 {
        base_limit
    } else {
        (base_limit / backend_count).max(1)
    }
}

/// Receives progress messages for delivery.
pub trait ProgressSink: Send + Sync {
    fn publish_error<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), BackendError>> {
        self.publish(text, None)
    }
    fn publish<'a>(
        &'a self,
        text: &'a str,
        reply_markup: Option<Vec<Vec<InlineButton>>>,
    ) -> BoxFuture<'a, Result<(), BackendError>>;
}

/// Queues progress updates as Telegram message edits.
pub struct EditQueueProgressSink {
    hub: Arc<crate::cron::CronHub>,
    chat_id: i64,
    message_id: i64,
    /// Delay before sending an edit in seconds.
    delay_secs: u64,
}

impl std::fmt::Debug for EditQueueProgressSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditQueueProgressSink")
            .field("chat_id", &self.chat_id)
            .field("message_id", &self.message_id)
            .finish_non_exhaustive()
    }
}

impl EditQueueProgressSink {
    pub fn new(hub: Arc<crate::cron::CronHub>, chat_id: i64, message_id: i64) -> Self {
        Self {
            hub,
            chat_id,
            message_id,
            delay_secs: 5,
        }
    }
}

impl ProgressSink for EditQueueProgressSink {
    // The job publishes the final error directly after draining progress.
    fn publish_error<'a>(&'a self, _text: &'a str) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }
    fn publish<'a>(
        &'a self,
        text: &'a str,
        reply_markup: Option<Vec<Vec<InlineButton>>>,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.hub.edit_queue.put(
                self.chat_id,
                self.message_id as i32,
                text.to_string(),
                self.delay_secs,
                reply_markup,
            );
            Ok(())
        })
    }
}

/// 实时渲染钩子；默认空实现，线上由 `realtime::ImageRealtimeHook` 接管。
pub trait RealtimeHook: Send + Sync {
    fn render<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        _request: &'a TaskRequest,
        _progress_text: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Receives progress events from a backend.
pub trait ProgressObserver: Send + Sync {
    fn on_progress<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        response: &'a SlaveResponse,
    ) -> BoxFuture<'a, Result<(), BackendError>>;

    fn on_error<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        error: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>>;
}

/// 单后端观察者当前节点数（取 tempinfo 的节点名列长度）。
fn current_count(client: &MiaoSpeedClient, node_key: &str) -> usize {
    client
        .accumulator
        .progress_data
        .get(node_key)
        .and_then(serde_json::Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

/// Discards progress events when updates are disabled.
#[derive(Debug, Default)]
pub struct NullProgressObserver;

impl ProgressObserver for NullProgressObserver {
    fn on_progress<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        _response: &'a SlaveResponse,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }

    fn on_error<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        _error: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Publishes progress for a single backend.
pub struct SingleBackendProgressObserver {
    pub sink: Option<Arc<dyn ProgressSink>>,
    pub realtime: Option<Arc<dyn RealtimeHook>>,
    pub update_interval_secs: f64,
    pub lang: Arc<dyn ProgressLang>,
    pub keys: ResultKeys,
    /// Checks whether the task and output format support live rendering.
    pub realtime_possible: bool,
    /// 任务消息坐标：用于读取「实时渲染」开关的当前状态。
    pub chat_id: i64,
    pub message_id: i64,
    /// Request associated with this progress display.
    pub request: Option<Arc<TaskRequest>>,
    /// Test label shown alongside progress.
    pub core_label: i32,
    /// Indicates a guest task using an inline message.
    pub inline_guest: bool,
}

impl std::fmt::Debug for SingleBackendProgressObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleBackendProgressObserver")
            .field("update_interval_secs", &self.update_interval_secs)
            .field("realtime_possible", &self.realtime_possible)
            .field("core_label", &self.core_label)
            .finish_non_exhaustive()
    }
}

impl SingleBackendProgressObserver {
    pub fn new(lang: Arc<dyn ProgressLang>, keys: ResultKeys) -> Self {
        Self {
            sink: None,
            realtime: None,
            update_interval_secs: 4.0,
            lang,
            keys,
            realtime_possible: false,
            chat_id: 0,
            message_id: 0,
            request: None,
            core_label: 0,
            inline_guest: false,
        }
    }

    /// Builds controls for the current realtime rendering state.
    pub(crate) fn progress_keyboard(&self, client: &MiaoSpeedClient) -> Vec<Vec<InlineButton>> {
        let lang = self.lang.as_ref();
        let limit = realtime_limit(client.metadata.total, super::ui::REALTIME_LIMIT);
        if !self.realtime_possible || client.metadata.total > 1 || client.nodes.len() > limit {
            return super::ui::stop_ikm(lang);
        }
        if crate::query::realtime_enabled(self.chat_id, self.message_id) {
            super::ui::conntest_ikm2(lang)
        } else {
            super::ui::conntest_ikm(lang)
        }
    }

    fn progress_text(&self, client: &MiaoSpeedClient, queuing: i64, backend_comment: &str) -> String {
        let current = current_count(client, &self.keys.node_name);
        format_single_progress(
            self.core_label,
            current,
            client.nodes.len(),
            queuing,
            backend_comment,
            self.lang.as_ref(),
        )
    }

    /// Publishes progress when the update interval has elapsed.
    pub async fn publish_text_if_due(
        &self,
        client: &mut MiaoSpeedClient,
        queuing: i64,
        keyboard: Option<Vec<Vec<InlineButton>>>,
        keys: &ResultKeys,
    ) -> Result<(), BackendError> {
        let current = current_count(client, &keys.node_name);
        let now = Instant::now();
        let should_publish = current <= 1
            || current == client.nodes.len()
            || (current.is_multiple_of(4)
                && now.duration_since(client.last_progress).as_secs_f64() > self.update_interval_secs);
        if !should_publish {
            return Ok(());
        }
        client.last_progress = now;
        let text = self.progress_text(client, queuing, &client.slave.comment);
        if let Some(sink) = &self.sink {
            sink.publish(&text, keyboard).await?;
        }
        Ok(())
    }

    pub async fn on_error(&self, error: &str, sink: Option<&Arc<dyn ProgressSink>>) -> Result<(), BackendError> {
        if let Some(sink) = sink {
            sink.publish_error(error).await?;
        }
        Ok(())
    }
}

impl ProgressObserver for SingleBackendProgressObserver {
    fn on_progress<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        response: &'a SlaveResponse,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            // Inline guest tests offer only the stop control during speed measurements.
            let keyboard = if self.inline_guest {
                (self.core_label == 1).then(|| super::ui::stop_ikm(self.lang.as_ref()))
            } else {
                Some(self.progress_keyboard(client))
            };
            let published = self
                .publish_text_if_due(client, response.Progress.Queuing, keyboard, &self.keys)
                .await;
            if self.realtime_possible
                && client.metadata.total <= 1
                && client.nodes.len() <= realtime_limit(client.metadata.total, super::ui::REALTIME_LIMIT)
                && crate::query::realtime_enabled(self.chat_id, self.message_id)
                && let (Some(hook), Some(request)) = (&self.realtime, &self.request)
            {
                let text = self.progress_text(client, response.Progress.Queuing, &client.slave.comment);
                if let Err(err) = hook.render(client, request, &text).await {
                    tracing::debug!(error = ?err, "实时渲染失败（已忽略）");
                }
            }
            published
        })
    }

    fn on_error<'a>(
        &'a self,
        _client: &'a mut MiaoSpeedClient,
        error: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            if let Some(sink) = &self.sink {
                sink.publish_error(error).await?;
            }
            Ok(())
        })
    }
}

/// Combines backend progress into one task message.
pub struct MultiBackendProgressObserver {
    pub chat_id: i64,
    pub message_id: i64,
    pub keyboard: Option<Vec<Vec<InlineButton>>>,
    pub update_interval_secs: f64,
    pub lang: Arc<dyn ProgressLang>,
    pub states: Vec<BackendProgressState>,
    pub sink: Option<Arc<dyn ProgressSink>>,
    last_update: Instant,
}

impl MultiBackendProgressObserver {
    pub fn new(
        chat_id: i64,
        message_id: i64,
        total_nodes: usize,
        comments: &[(String, String)],
        keyboard: Option<Vec<Vec<InlineButton>>>,
        lang: Arc<dyn ProgressLang>,
        sink: Option<Arc<dyn ProgressSink>>,
    ) -> Self {
        Self {
            chat_id,
            message_id,
            keyboard,
            update_interval_secs: 3.0,
            lang,
            states: comments
                .iter()
                .map(|(id, comment)| BackendProgressState::new(id.clone(), comment.clone(), total_nodes))
                .collect(),
            sink,
            last_update: Instant::now() - std::time::Duration::from_secs(3600),
        }
    }

    fn state_mut(&mut self, backend_id: &str) -> Option<&mut BackendProgressState> {
        self.states.iter_mut().find(|s| s.backend_id == backend_id)
    }

    /// 进度状态更新（不含 flush，锁内调用）。
    pub async fn update_state(
        &mut self,
        backend_id: &str,
        current: usize,
        total: usize,
        queuing: i64,
    ) -> Result<(), BackendError> {
        if let Some(state) = self.state_mut(backend_id) {
            state.current = current.min(total);
            state.total = total;
            state.queuing = queuing;
            state.status = BackendStatus::Running;
        }
        Ok(())
    }

    pub async fn set_error(&mut self, backend_id: &str, error: &str) -> Result<(), BackendError> {
        if let Some(state) = self.state_mut(backend_id) {
            state.error = error.to_string();
            state.status = BackendStatus::Failed;
        }
        self.flush_if_due(true).await
    }

    /// Marks the backend as finished.
    pub async fn mark_finished(&mut self, backend_id: &str) -> Result<(), BackendError> {
        if let Some(state) = self.state_mut(backend_id)
            && state.status != BackendStatus::Failed
        {
            state.status = BackendStatus::Finished;
            state.current = state.total;
        }
        self.flush_if_due(true).await
    }

    /// Flushes pending updates when the interval permits.
    pub async fn flush_if_due(&mut self, force: bool) -> Result<(), BackendError> {
        let now = Instant::now();
        if !force && now.duration_since(self.last_update).as_secs_f64() < self.update_interval_secs {
            return Ok(());
        }
        self.last_update = now;
        let text = self.build_text();
        if let Some(sink) = &self.sink {
            let keyboard = self.keyboard.clone();
            sink.publish(&text, keyboard).await?;
        }
        Ok(())
    }

    /// Formats the combined backend progress message.
    pub fn build_text(&self) -> String {
        let mut lines = vec![format!("{}\n", self.lang.get("progress_6"))];
        let mut errors = Vec::new();
        for state in &self.states {
            if !state.error.is_empty() {
                errors.push(format!("`{}:` {}\n", state.comment, state.error));
                continue;
            }
            let (bar, percentage) = progress_bar(state.current, state.total, self.lang.as_ref());
            let mut line = format!("`{}:` \n{} {:.1}%\n", state.comment, bar, percentage);
            if state.queuing > 0 {
                line += &format!(" (Q:{})", state.queuing);
            }
            lines.push(line);
        }
        lines.extend(errors);
        lines.join("\n")
    }
}

/// Shares progress state between backend observers.
pub struct MultiObserverHandle {
    pub observer: Arc<Mutex<MultiBackendProgressObserver>>,
    pub scheduler: Arc<dyn BackendScheduler>,
    pub keys: ResultKeys,
}

impl ProgressObserver for MultiObserverHandle {
    fn on_progress<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        response: &'a SlaveResponse,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let backend_id = client.slave.id.clone().unwrap_or_default();
            let current = current_count(client, &self.keys.node_name);
            let total = client.nodes.len();
            let queuing = response.Progress.Queuing;
            let index = client.metadata.index;
            let force = current >= total;
            {
                let mut observer = self.observer.lock().await;
                observer.update_state(&backend_id, current, total, queuing).await?;
            }
            self.scheduler.on_progress(index, current, total);
            let mut observer = self.observer.lock().await;
            observer.flush_if_due(force).await
        })
    }

    fn on_error<'a>(
        &'a self,
        client: &'a mut MiaoSpeedClient,
        error: &'a str,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let backend_id = client.slave.id.clone().unwrap_or_default();
            let mut observer = self.observer.lock().await;
            observer.set_error(&backend_id, error).await
        })
    }
}

/// Controls when each backend may begin work.
pub trait BackendScheduler: Send + Sync {
    fn wait(&self, index: usize) -> BoxFuture<'_, ()>;
    fn on_progress(&self, index: usize, current: usize, total: usize);
    fn on_finished(&self, index: usize);
}

/// Starts backends concurrently.
#[derive(Debug, Default)]
pub struct ParallelScheduler;

impl BackendScheduler for ParallelScheduler {
    fn wait(&self, _index: usize) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn on_progress(&self, _index: usize, _current: usize, _total: usize) {}
    fn on_finished(&self, _index: usize) {}
}

/// Coordinates start signals so a waiting backend can proceed after its predecessor exits.
#[derive(Debug)]
pub struct EventScheduler {
    events: Vec<Arc<tokio::sync::Notify>>,
    released: std::sync::Mutex<Vec<bool>>,
}

impl EventScheduler {
    pub fn new(backend_count: usize) -> Self {
        let backend_count = backend_count.max(1);
        let events = (0..backend_count)
            .map(|_| Arc::new(tokio::sync::Notify::new()))
            .collect();
        let released = vec![false; backend_count];
        let scheduler = Self {
            events,
            released: std::sync::Mutex::new(released),
        };
        if let Some(first) = scheduler.events.first() {
            first.notify_one();
        }
        scheduler
    }

    fn release_successor(&self, index: usize) {
        let mut guard = self.released.lock().unwrap_or_else(|e| e.into_inner());
        if index < guard.len() {
            if guard[index] {
                return;
            }
            guard[index] = true;
        }
        let successor = index.wrapping_add(1);
        if successor < self.events.len() {
            tracing::info!("MiaoSpeed scheduler released backend {successor} after backend {index}");
            self.events[successor].notify_one();
        }
    }
}

impl BackendScheduler for EventScheduler {
    fn wait(&self, index: usize) -> BoxFuture<'_, ()> {
        let event = self.events.get(index).cloned();
        Box::pin(async move {
            if let Some(event) = event {
                event.notified().await;
            }
        })
    }

    /// Signals that a backend has reported progress.
    fn on_progress(&self, _index: usize, _current: usize, _total: usize) {}

    fn on_finished(&self, index: usize) {
        self.release_successor(index);
    }
}

/// Starts the next backend on the first progress update.
#[derive(Debug)]
pub struct PipelineScheduler(pub EventScheduler);

impl BackendScheduler for PipelineScheduler {
    fn wait(&self, index: usize) -> BoxFuture<'_, ()> {
        self.0.wait(index)
    }
    fn on_progress(&self, index: usize, current: usize, _total: usize) {
        if current >= 1 {
            self.0.on_finished(index);
        }
    }
    fn on_finished(&self, index: usize) {
        self.0.on_finished(index);
    }
}

/// Starts each backend after its predecessor finishes.
#[derive(Debug)]
pub struct SequentialScheduler(pub EventScheduler);

impl BackendScheduler for SequentialScheduler {
    fn wait(&self, index: usize) -> BoxFuture<'_, ()> {
        self.0.wait(index)
    }
    fn on_progress(&self, index: usize, current: usize, total: usize) {
        if total > 0 && current >= total {
            self.0.on_finished(index);
        }
    }
    fn on_finished(&self, index: usize) {
        self.0.on_finished(index);
    }
}

/// Selects a scheduler for the configured execution mode.
pub fn create_scheduler(mode: Option<&str>, backend_count: usize) -> Arc<dyn BackendScheduler> {
    match mode {
        Some("pipeline") => Arc::new(PipelineScheduler(EventScheduler::new(backend_count))),
        Some("sequential") => Arc::new(SequentialScheduler(EventScheduler::new(backend_count))),
        _ => Arc::new(ParallelScheduler),
    }
}

/// Controls when speed tests may run.
pub struct SpeedTestGate {
    scheduler: Arc<dyn BackendScheduler>,
}

impl SpeedTestGate {
    pub fn new(num_backends: usize, mode: &str) -> Self {
        Self {
            scheduler: create_scheduler(Some(mode), num_backends.max(1)),
        }
    }

    pub async fn wait_for_start(&self, backend_index: usize) {
        self.scheduler.wait(backend_index).await;
    }

    pub fn signal_next(&self, backend_index: usize, current_count: usize, total_count: usize) {
        self.scheduler.on_progress(backend_index, current_count, total_count);
    }

    pub fn signal_on_error(&self, backend_index: usize) {
        self.scheduler.on_finished(backend_index);
    }
}

impl std::fmt::Debug for MultiBackendProgressObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiBackendProgressObserver")
            .field("chat_id", &self.chat_id)
            .field("message_id", &self.message_id)
            .field("update_interval_secs", &self.update_interval_secs)
            .field("states", &self.states)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MultiObserverHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiObserverHandle")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SpeedTestGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeedTestGate").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn progress_bar_bounded_20_cells() {
        struct Fixed;
        impl ProgressLang for Fixed {
            fn get(&self, key: &str) -> String {
                match key {
                    "KoiConfig_bot_bleft" => "[`".into(),
                    "KoiConfig_bot_bar" => "=".into(),
                    "KoiConfig_bot_bspace" => " ".into(),
                    "KoiConfig_bot_bright" => "`]".into(),
                    _ => String::new(),
                }
            }
        }
        let lang = Fixed;
        let (bar, pct) = progress_bar(0, 10, &lang);
        assert_eq!(bar, "[`                    `]");
        assert_eq!(pct, 0.0);
        let (bar, pct) = progress_bar(10, 10, &lang);
        assert_eq!(bar, "[`====================`]");
        assert_eq!(pct, 100.0);
        let (_, pct) = progress_bar(15, 10, &lang);
        assert_eq!(pct, 100.0, "超限截断到 100%");
    }

    /// 进度文本的「测试类型」行取自 `task_core_label`（1=速度/2=拓扑/3=连通性），
    /// 不应再是「未知测试进行中」。
    #[test]
    fn progress_text_uses_task_core_label() {
        let lang = koipy_core::localization::LanguagePack::from_yaml_str(include_str!(
            "../../../resources/localization/zh-CN.yml"
        ))
        .unwrap();
        assert!(
            format_single_progress(1, 3, 10, 0, "Local", &lang).contains("速度测试进行中"),
            "1 → progress_1"
        );
        assert!(
            format_single_progress(2, 3, 10, 0, "Local", &lang).contains("拓扑分析测试进行中"),
            "2 → progress_2"
        );
        assert!(
            format_single_progress(3, 3, 10, 0, "Local", &lang).contains("连通性测试进行中"),
            "3 → progress_3"
        );
        assert!(
            format_single_progress(0, 3, 10, 0, "Local", &lang).contains("未知测试进行中"),
            "未知标签回退文案"
        );
    }

    /// Checks that progress text reaches the edit queue.
    #[tokio::test]
    async fn edit_queue_sink_pushes_progress_text() {
        let hub = std::sync::Arc::new(crate::cron::CronHub::default());
        let sink = EditQueueProgressSink::new(hub.clone(), 42, 7);
        sink.publish("进度文本", None).await.unwrap();

        let items = hub.edit_queue.drain();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].chat_id, 42);
        assert_eq!(items[0].msg_id, 7);
        assert_eq!(items[0].text, "进度文本");
        assert_eq!(items[0].seconds, 5, "原版 delay=5");
    }

    #[tokio::test]
    async fn pipeline_scheduler_releases_on_first_progress() {
        let scheduler = create_scheduler(Some("pipeline"), 3);
        let s = scheduler.clone();
        let waiter = tokio::spawn(async move {
            s.wait(1).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        scheduler.on_progress(0, 1, 10);
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("pipeline 应在首个进度后放行")
            .unwrap();
    }

    #[tokio::test]
    async fn sequential_scheduler_releases_only_after_completion() {
        let scheduler = create_scheduler(Some("sequential"), 2);
        let s = scheduler.clone();
        let waiter = tokio::spawn(async move {
            s.wait(1).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        scheduler.on_progress(0, 5, 10);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!waiter.is_finished(), "未完成前 sequential 不得放行");
        scheduler.on_progress(0, 10, 10);
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("完成后应放行")
            .unwrap();
    }

    #[tokio::test]
    async fn error_releases_successor() {
        let scheduler = create_scheduler(Some("sequential"), 2);
        let s = scheduler.clone();
        let waiter = tokio::spawn(async move {
            s.wait(1).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        scheduler.on_finished(0);
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("出错也必须放行后继")
            .unwrap();
    }

    #[test]
    fn realtime_limit_splits_by_backends() {
        assert_eq!(realtime_limit(1, 40), 40);
        assert_eq!(realtime_limit(4, 40), 10);
        assert_eq!(realtime_limit(100, 40), 1, "除尽后至少为 1");
    }
}
