//! Connects task commands to backend execution and health checks.

use std::sync::Arc;

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use crate::command::MessageContext;
use crate::command::impls::task::TaskExecutor;
use crate::miaospeed::connections::ConnectionRegistry;
use crate::miaospeed::service::MiaoSpeedTaskService;
use crate::miaospeed::task_builder::{TaskDocument, TaskInvocation, TaskRequestBuilder};
use crate::miaospeed::task_types::{TaskRequest, TaskResult, new_task_id};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// TaskExecutor
// ---------------------------------------------------------------------------

/// 任务执行器：参数构造 → 服务执行。
pub struct MiaoSpeedTaskExecutor {
    pub service: Arc<MiaoSpeedTaskService>,
}

impl std::fmt::Debug for MiaoSpeedTaskExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MiaoSpeedTaskExecutor").finish_non_exhaustive()
    }
}

impl MiaoSpeedTaskExecutor {
    /// Builds a task request from the parsed command.
    pub fn build_task_request(
        &self,
        state: &AppState,
        ctx: &MessageContext,
        command: &str,
        args: &[String],
        options: &serde_json::Value,
    ) -> Result<TaskRequest, String> {
        let config = state.config();
        let language = state.language();

        let arguments: Vec<String> = args.iter().skip(1).cloned().collect();
        let reply_document = ctx
            .reply_to_message_id
            .and_then(|message_id| crate::cache::reply_document_id(ctx.chat_id, message_id));
        let invocation = TaskInvocation {
            actor_id: ctx.sender_id,
            command: command.to_string(),
            arguments,
            options: options.clone(),
            text: ctx.text.clone(),
            reply_text: ctx.reply_text.clone(),
            document: reply_document.map(|id| TaskDocument {
                file_id: Some(id.to_string()),
                file_unique_id: None,
            }),
        };

        let builder = TaskRequestBuilder::new(&config, &language);
        let mut request = builder
            .build_with(&invocation, None, false, true)
            .map_err(|e| e.to_string())?
            .request;

        if request.items.is_empty() {
            let all: Vec<String> = BuiltinItemPresetCatalog::items("all")
                .iter()
                .map(|s| s.to_string())
                .collect();
            request.merge_items(&all, &config);
        }
        if request.slaves.is_empty() {
            let slaves: Vec<MiaoSpeedSlave> = config
                .slaveConfig
                .parsed_slaves()
                .iter()
                .filter_map(crate::miaospeed::task_types::miaospeed_slave)
                .cloned()
                .collect();
            if slaves.is_empty() {
                return Err("❌没有可用的 miaospeed 后端".to_string());
            }
            request.slave = slaves.first().cloned();
            request.slaves = slaves;
        }

        request.snapshot = Some(super::task_types::TaskConfig(config));
        request.task.taskID = new_task_id();
        request.task.messageID = Some(ctx.reply_to_message_id.unwrap_or(ctx.message_id) as i64);
        request.task.chatID = Some(ctx.chat_id);
        request.task.botMsgID = Some(ctx.message_id as i64);
        request.task.botMsgChatID = Some(ctx.chat_id);
        Ok(request)
    }
}

impl TaskExecutor for MiaoSpeedTaskExecutor {
    fn plan(
        &self,
        ctx: &MessageContext,
        state: &AppState,
        command: &str,
        args: &[String],
        options: &serde_json::Value,
    ) -> Result<crate::command::impls::task::TaskPlan, String> {
        let request = self.build_task_request(state, ctx, command, args, options)?;
        Ok(crate::command::impls::task::TaskPlan {
            request,
            reply_text: "⏳任务已提交".to_string(),
        })
    }

    fn execute<'a>(
        &'a self,
        request: &'a mut TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<TaskResult, String>> {
        Box::pin(async move {
            let result = if request.slaves.len() > 1 {
                self.service.execute_multi(request, app_version, invoker, None).await
            } else {
                self.service.execute_single(request, app_version, invoker, None).await
            };
            result.map_err(|e| e.to_string())
        })
    }

    fn execute_with_observer<'a>(
        &'a self,
        request: &'a mut TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
        observer: Option<crate::miaospeed::client::SharedObserver>,
    ) -> futures_util::future::BoxFuture<'a, Result<TaskResult, String>> {
        Box::pin(async move {
            // 多后端也走 `execute`：它会按后端数量自己分派，观察者一路透传。
            self.service
                .execute(request, app_version, invoker, observer)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn execute_with_sink<'a>(
        &'a self,
        request: &'a mut TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
        sink: Option<std::sync::Arc<dyn crate::miaospeed::progress::ProgressSink>>,
    ) -> futures_util::future::BoxFuture<'a, Result<TaskResult, String>> {
        Box::pin(async move {
            self.service
                .execute_with_sink(request, app_version, invoker, sink)
                .await
                .map_err(|e| e.to_string())
        })
    }
}

/// Registers the task executor with the application state.
pub fn install_task_executor(
    state: &AppState,
    registry: Arc<ConnectionRegistry>,
    tg_client: Option<grammers_client::Client>,
) {
    state.set_task_executor_factory(Arc::new(move |state, config| {
        Arc::new(MiaoSpeedTaskExecutor {
            service: Arc::new(task_service(state, registry.clone(), tg_client.clone(), config)),
        })
    }));
}

fn task_service(
    state: &AppState,
    registry: Arc<ConnectionRegistry>,
    tg_client: Option<grammers_client::Client>,
    config: Arc<koipy_core::config::KoiConfig>,
) -> MiaoSpeedTaskService {
    let cleaner: Arc<dyn crate::miaospeed::service::ResultCleanHook> = Arc::new(
        crate::miaospeed::service::CoreResultCleaner::new(state.language(), &config.image.speedFormat),
    );
    let resources = state
        .resources_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("resources"));
    // 接上 CONFIG.runtime 默认值，否则 entrance/ipstack 为 None 会让拓扑图丢列。
    let mut service = MiaoSpeedTaskService::new(registry, state.language())
        .with_progress_hub(state.cron_hub())
        .with_cleaner(cleaner.clone())
        .with_speed_scheduling(config.slaveConfig.speedScheduling.clone())
        .with_runtime_defaults(config.runtime.clone());
    // 实时渲染需要 Telegram 客户端；离线场景（示例/测试）没有客户端，跳过。
    if let Some(tg_client) = tg_client {
        let realtime: Arc<dyn crate::miaospeed::realtime::RealtimeFactory> =
            Arc::new(crate::miaospeed::realtime::TelegramRealtimeFactory::new(
                tg_client,
                Arc::clone(&config),
                state.language(),
                resources,
                cleaner,
                koipy_core::VERSION,
            ));
        service = service.with_realtime_factory(realtime);
    }
    service
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;

    fn ctx(text: &str) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn config_with_local_slave() -> KoiConfig {
        let mut config = KoiConfig::default();
        let slave: serde_yaml::Value =
            serde_yaml::from_str("type: miaospeed\naddress: 127.0.0.1:8765\ncomment: local\n").unwrap();
        config.slaveConfig.slaves = Some(vec![slave]);
        config
    }

    fn executor_for(state: &AppState) -> MiaoSpeedTaskExecutor {
        MiaoSpeedTaskExecutor {
            service: Arc::new(MiaoSpeedTaskService::new(
                Arc::new(ConnectionRegistry::new()),
                state.language(),
            )),
        }
    }

    /// 回归：`/test <url>` 的 URL 必须取自第 1 个参数，而不是指令 token 本身。
    ///
    /// 曾误取 `args[0]`（= `/test`），导致 `job::load_proxies` 去读名为 `/test` 的文件，
    /// 报「读取 /test 失败: 系统找不到指定的文件。(os error 2)」。
    #[test]
    fn task_url_uses_first_argument_not_command_token() {
        let state = AppState::new(config_with_local_slave(), builtin_language());
        let executor = executor_for(&state);
        let request = executor
            .build_task_request(
                &state,
                &ctx("/test https://example.com/sub"),
                "test",
                &["/test?thread=4".to_string(), "https://example.com/sub".to_string()],
                &serde_json::Value::Null,
            )
            .expect("应构造出任务请求");
        assert_eq!(request.task.url, "https://example.com/sub");
        assert_ne!(request.task.site, "/test");
    }

    #[test]
    fn missing_url_is_rejected() {
        let state = AppState::new(config_with_local_slave(), builtin_language());
        let executor = executor_for(&state);
        assert!(
            executor
                .build_task_request(
                    &state,
                    &ctx("/test"),
                    "test",
                    &["/test".to_string()],
                    &serde_json::Value::Null
                )
                .is_err()
        );
    }

    /// Checks that positional filters reach the task's runtime options.
    #[test]
    fn positional_filters_land_in_runtime() {
        let state = AppState::new(config_with_local_slave(), builtin_language());
        let executor = executor_for(&state);
        let request = executor
            .build_task_request(
                &state,
                &ctx("/test https://example.com/sub HK JP"),
                "test",
                &[
                    "/test".to_string(),
                    "https://example.com/sub".to_string(),
                    "HK".to_string(),
                    "JP".to_string(),
                ],
                &serde_json::Value::Null,
            )
            .expect("应构造出任务请求");
        assert_eq!(request.task.url, "https://example.com/sub");
        assert_eq!(request.runtime.includeFilter, "HK");
        assert_eq!(request.runtime.excludeFilter, "JP");
    }

    /// Checks that command options set the runtime filters.
    #[test]
    fn option_filters_land_in_runtime() {
        let state = AppState::new(config_with_local_slave(), builtin_language());
        let executor = executor_for(&state);
        let options = koipy_core::cleaner::parse_command_option("/test?include=US&exclude=CN");
        let request = executor
            .build_task_request(
                &state,
                &ctx("/test https://example.com/sub"),
                "test",
                &[
                    "/test?include=US&exclude=CN".to_string(),
                    "https://example.com/sub".to_string(),
                ],
                &options,
            )
            .expect("应构造出任务请求");
        assert_eq!(request.runtime.includeFilter, "US");
        assert_eq!(request.runtime.excludeFilter, "CN");
    }
    #[test]
    fn reload_keeps_existing_task_settings_and_updates_new_tasks() {
        let state = AppState::new(config_with_local_slave(), builtin_language());
        let executor = executor_for(&state);
        let build = || {
            executor
                .build_task_request(
                    &state,
                    &ctx("/test https://example.org/sub"),
                    "test",
                    &["/test".into(), "https://example.org/sub".into()],
                    &serde_json::Value::Null,
                )
                .unwrap()
        };
        let before = build();
        let mut next = (*state.config()).clone();
        next.slaveConfig.speedScheduling = "sequential".into();
        next.runtime.speedThreads = Some(15);
        next.image.speedFormat = "MB/s".into();
        state.replace_config(next);
        let after = build();
        let registry = Arc::new(ConnectionRegistry::new());
        let old = task_service(&state, registry.clone(), None, before.config(&state));
        let new = task_service(&state, registry, None, after.config(&state));
        assert_eq!(old.speed_scheduling.as_deref(), Some("pipeline"));
        assert_eq!(new.speed_scheduling.as_deref(), Some("sequential"));
        assert_eq!(before.runtime.speedThreads, Some(4));
        assert_eq!(after.runtime.speedThreads, Some(15));
        assert_eq!(after.config(&state).image.speedFormat, "MB/s");
    }
}
