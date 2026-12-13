//! 对应 Python `bot/miaospeed/service.py`：任务服务编排（回调 → 请求构造 →
//! 执行 → 结果处理 → 输出）。
//!
//! CB-01 回调属独立模块（`crate::callbacks`）；结果清洗与「结果已就绪」通知
//! 分别以 [`ResultCleanHook`] / [`ResultPublisherHook`] 注入。
//! **实际的图/文/视频/JSON 投递在 [`crate::miaospeed::job::publish_result`]**，
//! 不在本模块。

use std::sync::Arc;

use serde_json::{Map, Value};

use koipy_core::config::RuntimeCfg;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::localization::LanguagePack;
use koipy_core::miaospeed::SlaveRequestConfigs;

use super::client::MiaoSpeedClient;
use super::client::SharedObserver;
use super::connections::ConnectionRegistry;
use super::domain::{BackendError, BackendExecution};
use super::progress::{MultiBackendProgressObserver, MultiObserverHandle, NullProgressObserver, create_scheduler};
use super::request::{BuiltRequest, MiaoSpeedRequestFactory, resolve_runtime_options};
use super::results::ResultKeys;
use super::task_types::{TaskRequest, TaskResult, now_secs};

/// 结果清洗钩子（对应 `ResultCleaner.start`；SUB-03 未接入前为恒等实现）。
pub trait ResultCleanHook: Send + Sync {
    fn clean(&self, data: Map<String, Value>, sort: Option<&str>, ping_url: &str) -> Map<String, Value>;
}

/// 恒等清洗（仅测试/占位用；线上路径由 [`CoreResultCleaner`] 替换）。
#[derive(Debug)]
pub struct IdentityCleaner;

impl ResultCleanHook for IdentityCleaner {
    fn clean(&self, data: Map<String, Value>, _sort: Option<&str>, _ping_url: &str) -> Map<String, Value> {
        data
    }
}

/// 真实结果清洗（对应原版 `ResultCleaner(...).start(...)`）。
///
/// 原版每个任务就地 `new` 一个 `ResultCleaner`；这里按 `SpeedFormat` 构造一次、全局复用
/// —— `ResultCleaner` 不持有跨任务状态（`_traffic_used_base` 只在同一次 `padding` 内用到）。
pub struct CoreResultCleaner {
    inner: koipy_core::cleaner::ResultCleaner,
}

impl std::fmt::Debug for CoreResultCleaner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreResultCleaner")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl CoreResultCleaner {
    /// `speed_format` 取自 `CONFIG.image.speedFormat`（原版 `SpeedFormat.from_str(...)`）。
    pub fn new(lang: Arc<LanguagePack>, speed_format: &str) -> Self {
        Self {
            inner: koipy_core::cleaner::ResultCleaner::new(lang, speed_format),
        }
    }
}

impl ResultCleanHook for CoreResultCleaner {
    fn clean(&self, data: Map<String, Value>, sort: Option<&str>, _ping_url: &str) -> Map<String, Value> {
        // 原版 `start(task_request.runtime.sort)`：None / 未知排序串都回落到「订阅原序」。
        self.inner.start(data, sort.unwrap_or(""))
    }
}

/// 结果发布钩子（对应 `ResultPublisher.publish`）。
///
/// 注意：**真正的图文/视频/JSON 投递不在这里**。任务结果的渲染与发送由
/// [`crate::miaospeed::job::publish_result`] 完成（渲染 → `results/` →
/// `image_queue` → cron 发送），本钩子只是 service 层的「结果已就绪」记录点。
pub trait ResultPublisherHook: Send + Sync {
    fn publish<'a>(
        &'a self,
        request: &'a TaskRequest,
        result: &'a TaskResult,
        source_config: &'a SlaveRequestConfigs,
    ) -> futures_util::future::BoxFuture<'a, Result<(), BackendError>>;
}

/// service 层的「结果已就绪」记录器（默认实现）。
///
/// 历史背景：DRAW-01 未接入时这里是个空操作，日志固定写
/// 「结果待发布（DRAW-01 未接入，图片输出为空操作）」。DRAW-01 早已接入
/// （`job::publish_result` 负责渲染与投递），但这条日志没跟着改，
/// 于是每次任务都会误导性地显示「未接入」。现在按 `?output=` 如实描述。
#[derive(Debug)]
pub struct TextResultPublisher;

impl ResultPublisherHook for TextResultPublisher {
    fn publish<'a>(
        &'a self,
        request: &'a TaskRequest,
        result: &'a TaskResult,
        _source_config: &'a SlaveRequestConfigs,
    ) -> futures_util::future::BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let nodes = result
                .data
                .get("节点名称")
                .and_then(|v| v.as_array())
                .map(Vec::len)
                .unwrap_or(0);
            tracing::info!(
                task = %request.task.site,
                nodes,
                output = %super::publishing::effective_output(request),
                "结果已就绪，交由发布链路渲染并投递"
            );
            Ok(())
        })
    }
}

/// 客户端文案适配（语言包 + 原版固定错误文案）。
#[derive(Debug)]
pub struct PackLangTexts {
    pub pack: Arc<LanguagePack>,
}
impl super::client::LangTexts for PackLangTexts {
    fn error(&self) -> &str {
        self.pack.get_or("error", "❌发生错误:")
    }
    fn ws_conn_err5(&self) -> &str {
        self.pack.get_or("ws_conn_err5", "❌测速任务已取消")
    }
    fn ws_conn_err4(&self) -> &str {
        self.pack.get_or("ws_conn_err4", "连接超时: 主端 --X--> *:")
    }
    fn ws_conn_err6(&self) -> &str {
        self.pack.get_or("ws_conn_err6", "❌发生错误: WebSocket连接已断开")
    }
    fn no_backend_progress(&self) -> &str {
        self.pack
            .get_or("backend_no_progress", "Backend produced no new node results")
    }
}

/// 任务服务（对应 `MiaoSpeedTaskService`）。
pub struct MiaoSpeedTaskService {
    pub request_factory: MiaoSpeedRequestFactory,
    pub keys: ResultKeys,
    pub registry: Arc<ConnectionRegistry>,
    pub cleaner: Arc<dyn ResultCleanHook>,
    pub publisher: Arc<dyn ResultPublisherHook>,
    pub lang: Arc<LanguagePack>,
    /// 对应 `CONFIG.slaveConfig.speedScheduling`（构造时注入以保持可测）。
    pub speed_scheduling: Option<String>,
    /// 对应 `CONFIG.image` 之外的 runtime 默认（`CONFIG.runtime`）。
    pub runtime_defaults: Option<RuntimeCfg>,
    /// 进度文本出口（`CronHub::edit_queue`）。为 `None` 时进度不发布（离线/单测）。
    pub progress_hub: Option<Arc<crate::cron::CronHub>>,
    /// 实时渲染器工厂（线上由 telegram 层注入；为 `None` 时实时按钮只是开关）。
    pub realtime_factory: Option<Arc<dyn crate::miaospeed::realtime::RealtimeFactory>>,
}

impl std::fmt::Debug for MiaoSpeedTaskService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MiaoSpeedTaskService")
            .field("keys", &self.keys)
            .field("speed_scheduling", &self.speed_scheduling)
            .field("runtime_defaults", &self.runtime_defaults)
            .finish_non_exhaustive()
    }
}

impl MiaoSpeedTaskService {
    pub fn new(registry: Arc<ConnectionRegistry>, lang: Arc<LanguagePack>) -> Self {
        Self {
            request_factory: MiaoSpeedRequestFactory,
            keys: ResultKeys::from_pack(&lang),
            registry,
            cleaner: Arc::new(IdentityCleaner),
            publisher: Arc::new(TextResultPublisher),
            lang,
            speed_scheduling: None,
            runtime_defaults: None,
            progress_hub: None,
            realtime_factory: None,
        }
    }

    /// 接上进度文本出口（对应原版 `ws_message_queue` 的进程级单例）。
    pub fn with_progress_hub(mut self, hub: Arc<crate::cron::CronHub>) -> Self {
        self.progress_hub = Some(hub);
        self
    }

    /// 接上实时渲染器工厂（对应原版 `SingleBackendProgressObserver(realtime_renderer=...)`）。
    pub fn with_realtime_factory(mut self, factory: Arc<dyn crate::miaospeed::realtime::RealtimeFactory>) -> Self {
        self.realtime_factory = Some(factory);
        self
    }

    /// 为某个任务构造「编辑队列」进度出口；坐标缺失或无 hub 时返回 `None`。
    fn progress_sink_for(&self, request: &TaskRequest) -> Option<Arc<dyn crate::miaospeed::progress::ProgressSink>> {
        let hub = self.progress_hub.clone()?;
        let chat_id = request.task.botMsgChatID?;
        let message_id = request.task.botMsgID?;
        Some(Arc::new(crate::miaospeed::progress::EditQueueProgressSink::new(
            hub, chat_id, message_id,
        )))
    }

    /// 构造单后端进度观察者（对应原版 `SingleBackendProgressObserver(...)`）。
    ///
    /// 原版在 `on_progress` 里从 `request` 现算 `task_core_label`、`contain_speed()`
    /// 与实时渲染的前置条件；Rust 侧观察者不持有 request，故在此注入。
    fn build_single_observer(
        &self,
        request: &TaskRequest,
        sink: Option<Arc<dyn crate::miaospeed::progress::ProgressSink>>,
    ) -> crate::miaospeed::progress::SingleBackendProgressObserver {
        let mut observer =
            crate::miaospeed::progress::SingleBackendProgressObserver::new(self.lang.clone(), self.keys.clone());
        observer.sink = sink;
        observer.core_label = crate::miaospeed::progress::task_core_label(request);
        observer.chat_id = request.task.botMsgChatID.unwrap_or(0);
        observer.message_id = request.task.botMsgID.unwrap_or(0);
        // 实时渲染：请求快照 + 渲染器（工厂未注入时为 None，按钮只是开关）。
        observer.request = Some(Arc::new(request.clone()));
        observer.realtime = self
            .realtime_factory
            .as_ref()
            .and_then(|factory| factory.create(request, observer.chat_id, observer.message_id as i32));
        // 实时渲染的静态条件，对应原版 `RealtimeRenderer.render` 开头的早退判断：
        // `metadata.total > 1` / `output ∉ {image, video}` / `not contain_speed()` → 直接返回。
        // 单后端与节点数额度在发进度时按 `client` 现算（见 `progress_keyboard`）。
        let output = request
            .runtime
            .output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::miaospeed::task_types::OUTPUT_IMAGE);
        observer.realtime_possible = request.contain_speed()
            && matches!(
                output,
                crate::miaospeed::task_types::OUTPUT_IMAGE | crate::miaospeed::task_types::OUTPUT_VIDEO
            );
        observer
    }

    pub fn with_cleaner(mut self, cleaner: Arc<dyn ResultCleanHook>) -> Self {
        self.cleaner = cleaner;
        self
    }

    pub fn with_publisher(mut self, publisher: Arc<dyn ResultPublisherHook>) -> Self {
        self.publisher = publisher;
        self
    }

    pub fn with_speed_scheduling(mut self, mode: impl Into<String>) -> Self {
        self.speed_scheduling = Some(mode.into());
        self
    }

    pub fn with_runtime_defaults(mut self, defaults: RuntimeCfg) -> Self {
        self.runtime_defaults = Some(defaults);
        self
    }

    fn lang_texts(&self) -> PackLangTexts {
        PackLangTexts {
            pack: self.lang.clone(),
        }
    }

    /// 对应 `execute`。
    pub async fn execute(
        &self,
        task_request: &mut TaskRequest,
        app_version: &str,
        default_invoker: &str,
        observer: Option<SharedObserver>,
    ) -> Result<TaskResult, BackendError> {
        if task_request.slaves.len() > 1 {
            // 多后端的 `observer` 参数在原版里就不会被使用（多后端观察者在
            // `execute_multi` 内部构造），这里保持一致；需要自定义进度出口时
            // 走 [`Self::execute_with_sink`]。
            self.execute_multi(task_request, app_version, default_invoker, None)
                .await
        } else {
            if task_request.slave.is_none() {
                task_request.slave = task_request.slaves.first().cloned();
            }
            self.execute_single(task_request, app_version, default_invoker, observer)
                .await
        }
    }

    /// guest 内联路径：进度出口由调用方提供（编辑内联消息），单/多后端一致。
    ///
    /// 对应原版把 `context.progress_sink`（`InlineProgressSink`）传进
    /// `submissions.execute`：单后端 → `SingleBackendProgressObserver(sink=...)`，
    /// 多后端 → `MultiBackendProgressObserver(responder=...)`。
    pub async fn execute_with_sink(
        &self,
        task_request: &mut TaskRequest,
        app_version: &str,
        default_invoker: &str,
        sink: Option<Arc<dyn crate::miaospeed::progress::ProgressSink>>,
    ) -> Result<TaskResult, BackendError> {
        if task_request.slaves.len() > 1 {
            self.execute_multi(task_request, app_version, default_invoker, sink)
                .await
        } else {
            if task_request.slave.is_none() {
                task_request.slave = task_request.slaves.first().cloned();
            }
            // guest 没有任务消息坐标（botMsgID 为空），实时渲染分支整体关闭：
            // 原版 sink 路径只有「🛑中止测试」，没有实时渲染按钮。
            let mut observer = self.build_single_observer(task_request, sink);
            observer.realtime_possible = false;
            observer.inline_guest = true;
            self.execute_single(task_request, app_version, default_invoker, Some(Arc::new(observer)))
                .await
        }
    }

    /// 对应 `execute_single`。
    pub async fn execute_single(
        &self,
        task_request: &mut TaskRequest,
        app_version: &str,
        default_invoker: &str,
        observer: Option<SharedObserver>,
    ) -> Result<TaskResult, BackendError> {
        let Some(slave) = task_request.slave.clone() else {
            return Err(BackendError::Configuration(
                "SlaveType must be MiaoSpeed. Please check your SlaveRequest Object.".to_string(),
            ));
        };
        task_request.runtime = resolve_runtime_options(&task_request.runtime, self.runtime_defaults.as_ref());
        let built = self.build_request(task_request, &slave, 0, 1, app_version, default_invoker)?;
        // 回填实际 wire 配置，供渲染层取 `DownloadThreading`（对应原版 `publish(..., source_config)`）。
        task_request.configs = Some(built.config.clone());
        let mut client = MiaoSpeedClient::new(
            built.spec.slave.clone(),
            built.spec.request.clone(),
            built.spec.nodes.clone(),
            built.spec.metadata,
        )
        .map_err(|e| BackendError::Configuration(e.to_string()))?;
        if task_request.contain_geo() {
            client.set_geo(&task_request.runtime);
        }
        let task_key = super::domain::connection_key(
            &task_request.task.taskID,
            task_request.task.botMsgChatID.unwrap_or(0),
            task_request.task.botMsgID.unwrap_or(0),
        );
        let observer: super::client::SharedObserver = match observer {
            Some(observer) => observer,
            // 线上路径：接上「编辑队列」出口，进度才会真正发出去。
            None => match self.progress_sink_for(task_request) {
                Some(sink) => Arc::new(self.build_single_observer(task_request, Some(sink))),
                None => Arc::new(NullProgressObserver),
            },
        };
        let lang_texts = self.lang_texts();
        let mut result = client
            .start(&task_key, &self.registry, Some(observer), &lang_texts)
            .await;
        if result.data.get("error").is_some() {
            return Ok(result);
        }
        let sort = task_request.runtime.sort.clone();
        let ping_url = built.config.PingAddress.clone();
        result.data = self.cleaner.clean(result.data, sort.as_deref(), &ping_url);
        self.publisher.publish(task_request, &result, &built.config).await?;
        Ok(result)
    }

    /// 对应 `execute_multi`：并发执行全部后端，最后合并。
    ///
    /// `sink` 为 guest 内联路径提供的进度出口（`None` 时走「编辑队列」）；
    /// 单后端的自定义观察者走 `execute_single` 的 `observer` 参数。
    pub async fn execute_multi(
        &self,
        task_request: &mut TaskRequest,
        app_version: &str,
        default_invoker: &str,
        sink: Option<Arc<dyn crate::miaospeed::progress::ProgressSink>>,
    ) -> Result<TaskResult, BackendError> {
        if task_request.slaves.is_empty() {
            return Err(BackendError::Configuration("ms_no_slave".to_string()));
        }
        if task_request.slaves.len() == 1 {
            task_request.slave = task_request.slaves.first().cloned();
            // 防御分支：只有 guest 内联路径会带 `sink`；聊天路径（None）保持
            // 「execute_single 自建编辑队列观察者」的原有语义。
            let observer: Option<SharedObserver> = sink.map(|sink| {
                let mut single = self.build_single_observer(task_request, Some(sink));
                single.inline_guest = true;
                single.realtime_possible = false;
                Arc::new(single) as SharedObserver
            });
            return self
                .execute_single(task_request, app_version, default_invoker, observer)
                .await;
        }
        task_request.runtime = resolve_runtime_options(&task_request.runtime, self.runtime_defaults.as_ref());
        let slaves = task_request.slaves.clone();
        let mut built_requests = Vec::with_capacity(slaves.len());
        for (index, slave) in slaves.iter().enumerate() {
            let built = self.build_request(task_request, slave, index, slaves.len(), app_version, default_invoker)?;
            built_requests.push(built);
        }
        // 多后端取第一个后端的 wire 配置（原版 `publish(..., built_requests[0].config)`）。
        if let Some(first) = built_requests.first() {
            task_request.configs = Some(first.config.clone());
        }

        let is_speed = task_request.contain_speed();
        let mode = if is_speed {
            self.speed_scheduling.as_deref()
        } else {
            None
        };
        let scheduler = create_scheduler(mode, slaves.len());
        let comments: Vec<(String, String)> = slaves
            .iter()
            .map(|s| (s.id.clone().unwrap_or_default(), s.comment.clone()))
            .collect();
        // 原版 `MultiBackendProgressObserver(..., STOP_IKM if is_speed else None, ...)`：
        // 多后端测速同样要在进度消息上保留「🛑中止测试」。
        let multi_keyboard = is_speed.then(|| super::ui::stop_ikm(self.lang.as_ref()));
        let multi_observer = Arc::new(tokio::sync::Mutex::new(MultiBackendProgressObserver::new(
            task_request.task.botMsgChatID.unwrap_or(0),
            task_request.task.botMsgID.unwrap_or(0),
            task_request.proxies.len(),
            &comments,
            multi_keyboard,
            self.lang.clone(),
            // 线上路径：多后端进度走「编辑队列」；guest 内联路径由 `sink` 提供。
            sink.or_else(|| self.progress_sink_for(task_request)),
        )));
        let observer_handle: SharedObserver = Arc::new(MultiObserverHandle {
            observer: multi_observer.clone(),
            scheduler: scheduler.clone(),
            keys: self.keys.clone(),
        });
        let lang_texts = Arc::new(self.lang_texts());

        // 并发执行（对应 asyncio.gather）；每个后端先等 gate 放行。
        let mut handles = Vec::with_capacity(built_requests.len());
        for built in &built_requests {
            let spec = built.spec.clone();
            let built_config = built.config.clone();
            let task_request_snapshot = task_request.clone();
            let registry = self.registry.clone();
            let scheduler = scheduler.clone();
            let observer: SharedObserver = observer_handle.clone();
            let lang_texts = lang_texts.clone();
            handles.push(tokio::spawn(async move {
                let index = spec.metadata.index;
                scheduler.wait(index).await;
                let execution = run_backend(
                    &task_request_snapshot,
                    spec,
                    built_config,
                    registry,
                    observer,
                    lang_texts,
                )
                .await;
                scheduler.on_finished(index);
                execution
            }));
        }
        let mut executions: Vec<BackendExecution> = Vec::with_capacity(handles.len());
        for handle in handles {
            match handle.await {
                Ok(execution) => executions.push(execution),
                Err(e) => {
                    tracing::error!("backend task join failed: {e}");
                    let now = now_secs();
                    executions.push(BackendExecution {
                        slave: MiaoSpeedSlave::default(),
                        result: TaskResult {
                            data: {
                                let mut data = Map::new();
                                data.insert("error".to_string(), Value::String(format!("join failed: {e}")));
                                data
                            },
                            error: None,
                            startTime: now,
                            endTime: now,
                            timeUsed: 0.0,
                        },
                        request_config: Value::Object(Map::new()),
                    });
                }
            }
        }
        // 收尾：未失败的后端标记完成并强推一次进度（原版 mark_finished）。
        {
            let mut observer = multi_observer.lock().await;
            for execution in &executions {
                if execution.result.data.get("error").is_none() {
                    let backend_id = execution.slave.id.clone().unwrap_or_default();
                    let _ = observer.mark_finished(&backend_id).await;
                }
            }
        }

        let final_result = self.process_multi_results(task_request, &executions);
        self.publisher
            .publish(task_request, &final_result, &built_requests[0].config)
            .await?;
        Ok(final_result)
    }

    /// 对应 `_process_multi_results`。
    fn process_multi_results(&self, task_request: &TaskRequest, executions: &[BackendExecution]) -> TaskResult {
        let results: Vec<TaskResult> = executions.iter().map(|e| e.result.clone()).collect();
        let names: Vec<String> = executions.iter().map(|e| e.slave.comment.clone()).collect();
        if task_request.contain_geo() {
            let threads = executions
                .first()
                .map(|e| SlaveRequestConfigs::from_obj(&e.request_config).DownloadThreading)
                .unwrap_or(4);
            return super::super::backend::merge::merge_geo_results(&results, &names, threads, &self.keys);
        }
        let mut cleaned: Vec<TaskResult> = Vec::with_capacity(results.len());
        for execution in executions {
            let mut result = execution.result.clone();
            let has_error = result.data.get("error").is_some_and(|v| !v.is_null());
            if !has_error {
                let ping_url = SlaveRequestConfigs::from_obj(&execution.request_config).PingAddress;
                // 原版多后端逐个后端清洗时**固定**用「订阅原序」（不是 task 的 sort）。
                result.data = self
                    .cleaner
                    .clean(result.data, Some(koipy_core::config::model::SORT_ORIGIN), &ping_url);
            }
            cleaned.push(result);
        }
        super::super::backend::merge::BackendResultMerger {
            keys: self.keys.clone(),
        }
        .merge(
            &cleaned,
            &names,
            if task_request.proxies.is_empty() {
                None
            } else {
                Some(&task_request.proxies)
            },
        )
    }

    fn build_request(
        &self,
        task_request: &TaskRequest,
        slave: &MiaoSpeedSlave,
        index: usize,
        total: usize,
        app_version: &str,
        default_invoker: &str,
    ) -> Result<BuiltRequest, BackendError> {
        self.request_factory
            .build(task_request, slave, index, total, app_version, default_invoker)
            .map_err(|e| BackendError::Configuration(e.to_string()))
    }
}

/// 执行单个后端（对应 `MiaoSpeedTaskService._run_backend` 的任务体）。
async fn run_backend(
    task_request: &TaskRequest,
    spec: super::domain::BackendRunSpec,
    built_config: SlaveRequestConfigs,
    registry: Arc<ConnectionRegistry>,
    observer: SharedObserver,
    lang_texts: Arc<PackLangTexts>,
) -> BackendExecution {
    let start = now_secs();
    match MiaoSpeedClient::new(
        spec.slave.clone(),
        spec.request.clone(),
        spec.nodes.clone(),
        spec.metadata,
    ) {
        Ok(mut client) => {
            if task_request.contain_geo() {
                client.set_geo(&task_request.runtime);
            }
            let task_key = super::domain::connection_key(
                &task_request.task.taskID,
                task_request.task.botMsgChatID.unwrap_or(0),
                task_request.task.botMsgID.unwrap_or(0),
            );
            let result = client
                .start(&task_key, &registry, Some(observer), lang_texts.as_ref())
                .await;
            BackendExecution {
                slave: spec.slave.clone(),
                result,
                request_config: built_config.to_wire_value(),
            }
        }
        Err(error) => {
            tracing::error!("Failed to initialize backend {}: {error}", spec.slave.comment);
            let now = now_secs();
            BackendExecution {
                slave: spec.slave.clone(),
                result: TaskResult {
                    data: {
                        let mut data = Map::new();
                        data.insert("error".to_string(), Value::String(format!("❌发生错误: {error}")));
                        data
                    },
                    error: None,
                    startTime: start,
                    endTime: now,
                    timeUsed: (now - start).max(0.0),
                },
                request_config: built_config.to_wire_value(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::miaospeed::task_types::TaskRequest;
    use koipy_core::miaospeed::{SlaveRequest, SlaveRequestBasics, SlaveRequestMatrixEntry, SlaveRequestOptions};

    fn service() -> MiaoSpeedTaskService {
        MiaoSpeedTaskService::new(
            Arc::new(ConnectionRegistry::default()),
            Arc::new(crate::state::builtin_language()),
        )
    }

    fn request_with(items: &[&str], output: Option<&str>) -> TaskRequest {
        let mut request = TaskRequest::default();
        request.task.botMsgChatID = Some(100);
        request.task.botMsgID = Some(7);
        request.runtime.output = output.map(str::to_string);
        for name in items {
            request.items.push(koipy_core::types::items::ItemType {
                name: (*name).to_string(),
                script: None,
            });
        }
        request
    }

    /// 不连网的客户端：只用它的 `nodes.len()` / `metadata.total` 做键盘判定。
    fn client_with(nodes: usize, total: usize) -> crate::miaospeed::client::MiaoSpeedClient {
        let slave = koipy_core::config::model::MiaoSpeedSlave {
            address: Some("127.0.0.1:9".to_string()),
            tls: false,
            token: Some("t".to_string()),
            ..Default::default()
        };
        let request = SlaveRequest {
            Options: SlaveRequestOptions {
                Filter: String::new(),
                Matrices: vec![SlaveRequestMatrixEntry::ping()],
            },
            Basics: SlaveRequestBasics {
                ID: "t".to_string(),
                Slave: "fake".to_string(),
                SlaveName: "fake".to_string(),
                Invoker: String::new(),
                Version: String::new(),
            },
            ..Default::default()
        };
        let nodes = (0..nodes)
            .map(|i| serde_json::json!({ "name": format!("n{i}") }))
            .collect();
        crate::miaospeed::client::MiaoSpeedClient::new(
            slave,
            request,
            nodes,
            crate::miaospeed::domain::BackendRunMetadata { index: 0, total },
        )
        .unwrap()
    }

    fn callbacks(board: &[Vec<crate::query::InlineButton>]) -> Vec<String> {
        board.iter().flatten().map(|b| b.callback_data.clone()).collect()
    }

    /// 中止按钮：无论测项是什么，进度键盘都必须带「🛑中止测试」。
    #[test]
    fn progress_keyboard_always_has_stop_button() {
        for items in [&["TEST_PING_RTT"][..], &["SPEED_AVERAGE"][..], &["GEOIP_INBOUND"][..]] {
            let observer = service().build_single_observer(&request_with(items, None), None);
            let board = observer.progress_keyboard(&client_with(3, 1));
            assert!(
                callbacks(&board).iter().any(|c| c == crate::query::Api::SPEED_STOP),
                "测项 {items:?} 的进度键盘必须带中止按钮"
            );
        }
    }

    /// 实时渲染按钮的出现条件：单后端 + 测速 + 输出 image/video + 节点数不超额度。
    #[test]
    fn progress_keyboard_realtime_gating() {
        // 非测速（只有 ping）：不出现实时按钮。
        let observer = service().build_single_observer(&request_with(&["TEST_PING_RTT"], None), None);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 1))),
            vec![crate::query::Api::SPEED_STOP]
        );

        // 测速 + image：出现实时按钮（默认关闭态 → SPEED_REALTIME）。
        let observer = service().build_single_observer(&request_with(&["SPEED_AVERAGE"], None), None);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 1))),
            vec![crate::query::Api::SPEED_REALTIME, crate::query::Api::SPEED_STOP]
        );

        // 输出 json：实时渲染无意义 → 不出现。
        let observer = service().build_single_observer(&request_with(&["SPEED_AVERAGE"], Some("json")), None);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 1))),
            vec![crate::query::Api::SPEED_STOP]
        );

        // 节点数超过实时额度（默认 40）→ 不出现。
        let observer = service().build_single_observer(&request_with(&["SPEED_AVERAGE"], None), None);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(41, 1))),
            vec![crate::query::Api::SPEED_STOP]
        );

        // 多后端 → 不出现（原版 `metadata.total > 1` 直接返回）。
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 2))),
            vec![crate::query::Api::SPEED_STOP]
        );
    }

    /// 用户点过「实时渲染」后，后续进度编辑要沿用开启态（CONNTESTIKM2）。
    #[test]
    fn progress_keyboard_follows_realtime_toggle_state() {
        let observer = service().build_single_observer(&request_with(&["SPEED_AVERAGE"], None), None);
        crate::query::set_realtime_enabled(100, 7, true);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 1))),
            vec![crate::query::Api::SPEED_REALTIME2, crate::query::Api::SPEED_STOP]
        );
        crate::query::clear_realtime_state(100, 7);
        assert_eq!(
            callbacks(&observer.progress_keyboard(&client_with(3, 1))),
            vec![crate::query::Api::SPEED_REALTIME, crate::query::Api::SPEED_STOP]
        );
    }
}
