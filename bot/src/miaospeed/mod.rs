//! MS-03：单后端执行 / 进度 / 取消（对应 Python `bot/miaospeed/*`）。
//!
//! - [`domain`]      ← `bot/miaospeed/domain.py`
//! - [`task_types`]  ← `utils/types/task.py`（任务层类型）
//! - [`request`]     ← `bot/miaospeed/request.py`
//! - [`connections`] ← `bot/miaospeed/connections.py`
//! - [`client`]      ← `bot/miaospeed/client.py`
//! - [`results`]     ← `bot/miaospeed/results.py`（累加器部分）
//! - [`progress`]    ← `bot/miaospeed/progress.py`
//! - [`service`]     ← `bot/miaospeed/service.py`
//! - [`ui`]          ← `bot/miaospeed/ui.py`
//!
//! 多后端编排（`bot/backend.py`）在 [`crate::backend`]。

pub mod client;
pub mod connections;
pub mod domain;
pub mod executor;
pub mod job;
pub mod progress;
pub mod publishing;
pub mod realtime;
pub mod request;
pub mod results;
pub mod service;
pub mod submit;
pub mod task_builder;
pub mod task_types;
pub mod ui;

pub use client::{LangTexts, MiaoSpeedClient, PING_READ_TIMEOUT, SESSION_IDLE_TIMEOUT, SharedObserver};
pub use connections::{ConnectionGuard, ConnectionRegistry};
pub use domain::{BackendError, BackendExecution, BackendRunMetadata, BackendRunSpec};
pub use progress::{
    BackendScheduler, BackendStatus, MultiBackendProgressObserver, MultiObserverHandle, NullProgressObserver,
    ParallelScheduler, PipelineScheduler, ProgressLang, ProgressObserver, ProgressSink, SequentialScheduler,
    SingleBackendProgressObserver, SpeedTestGate, create_scheduler, format_single_progress, progress_bar,
    realtime_limit, task_core_label,
};
pub use request::{
    BuiltRequest, DEFAULT_BUILD_TOKEN, MiaoSpeedRequestFactory, build_request_matrix, normalize_slave,
    resolve_runtime_options,
};
pub use service::{IdentityCleaner, MiaoSpeedTaskService, ResultCleanHook, ResultPublisherHook, TextResultPublisher};
pub use submit::TaskSubmissionService;
pub use task_builder::{
    TaskBuildError, TaskDocument, TaskInvocation, TaskProfile, TaskRequestBuildResult, TaskRequestBuilder,
    TaskRuleResolution, TaskRuleResolver, get_builtin_task_profile,
};
pub use task_types::{SlaveRuntimeOption, Task, TaskRequest, TaskResult, new_task_id, now_secs};
pub use ui::{REALTIME_LIMIT, conntest_ikm, conntest_ikm2, stop_ikm};
