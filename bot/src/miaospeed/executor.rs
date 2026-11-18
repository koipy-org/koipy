//! TG-03 接线：`TaskExecutor` / `BackendPinger` 的 miaospeed 真实实现。
//!
//! - `MiaoSpeedBackendPinger`：`/checkslave(s)` 的后端连通性探测
//!   （原版 `bot/impl/command/checkslaves.py` 的 `safe_ping` 路径）。
//! - `MiaoSpeedTaskExecutor`：`/test` `/speed` `/uspeed` `/analyze` `/topo`
//!   的任务参数构造与提交。节点来源依赖 SUB-01（订阅拉取），在节点为空时
//!   返回明确的缺口提示而不是执行空任务。

use std::sync::Arc;

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use crate::command::MessageContext;
use crate::command::impls::sub::BackendPinger;
use crate::command::impls::task::TaskExecutor;
use crate::miaospeed::connections::ConnectionRegistry;
use crate::miaospeed::domain::BackendRunMetadata;
use crate::miaospeed::service::MiaoSpeedTaskService;
use crate::miaospeed::task_builder::{TaskDocument, TaskInvocation, TaskRequestBuilder};
use crate::miaospeed::task_types::{TaskRequest, TaskResult, new_task_id};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// BackendPinger
// ---------------------------------------------------------------------------

/// 对应原版 `safe_ping`：同步签名，内部走当前 tokio runtime。
///
/// 无运行时（单元测试）时返回 `(0, "N/A")`，与原版探测失败同形。
#[derive(Debug)]
pub struct MiaoSpeedBackendPinger;

impl BackendPinger for MiaoSpeedBackendPinger {
    fn ping(&self, slave: &koipy_core::config::ParsedSlave) -> (i64, String) {
        let Some(ms) = crate::miaospeed::task_types::miaospeed_slave(slave) else {
            return (0, "N/A".to_string());
        };
        let slave = ms.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // handler 同步上下文：借多线程 runtime 阻塞等待（app 使用
                // rt-multi-thread，block_in_place 可用）。
                tokio::task::block_in_place(|| {
                    handle.block_on(async move { MiaoSpeedSlavePinger::ping_slave(&slave).await })
                })
            }
            Err(_) => (0, "N/A".to_string()),
        }
    }
}

/// ping 的异步本体（供异步调用方直接复用）。
#[derive(Debug)]
pub struct MiaoSpeedSlavePinger;

impl MiaoSpeedSlavePinger {
    pub async fn ping_slave(slave: &MiaoSpeedSlave) -> (i64, String) {
        // isalive 语义：用 Ping 矩阵构造一次请求，测 RTT + 版本。
        let request = koipy_core::miaospeed::SlaveRequest {
            Options: koipy_core::miaospeed::SlaveRequestOptions {
                Filter: String::new(),
                Matrices: vec![koipy_core::miaospeed::SlaveRequestMatrixEntry::ping()],
            },
            Basics: koipy_core::miaospeed::SlaveRequestBasics {
                ID: String::new(),
                Slave: String::new(),
                SlaveName: String::new(),
                Invoker: slave.invoker.clone().unwrap_or_default(),
                Version: String::new(),
            },
            ..Default::default()
        };
        let metadata = BackendRunMetadata { index: 0, total: 1 };
        let Ok(client) = MiaoSpeedClientForPing::new(slave.clone(), request, Vec::new(), metadata) else {
            return (0, "N/A".to_string());
        };
        client.ping().await
    }
}

use crate::miaospeed::client::MiaoSpeedClient as MiaoSpeedClientForPing;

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
    /// 从指令构造任务请求（对应原版 `test.py` 的 SlaveRequest 组装骨架）。
    ///
    /// 节点来源（SUB-01 订阅拉取）未接入时 `proxies` 为空，由 [`Self::submit`]
    /// 拦截并回缺口提示。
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

        // `args` 与 Python 的 `tgargs` 同形：第 0 项是指令 token（`/test?...`），
        // 真参数从第 1 项起（对应原版 `arguments = tgargs[1:]`）。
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

        // 非交互路径没有选择器，先用全局 runtime 打底（原版由选择器逐项填充，
        // 故这里等价于「用配置默认值代替用户未做的选择」）。
        let mut seed = TaskRequest::default();
        seed.runtime.from_runtime(&config.runtime);

        // 普通消息路径用 `enforce_rule_owner=False`（原版 `process()` 如此），
        // 规则归属由上层另行校验。
        let builder = TaskRequestBuilder::new(&config, &language);
        let mut request = builder
            .build_with(&invocation, Some(seed), false, true)
            .map_err(|e| e.to_string())?
            .request;

        // 测项兜底：`test` 的 profile 为空（原版由选择器选），非交互时跑全集。
        if request.items.is_empty() {
            let all: Vec<String> = BuiltinItemPresetCatalog::items("all")
                .iter()
                .map(|s| s.to_string())
                .collect();
            request.merge_items(&all, &config);
        }
        // 后端兜底：没有规则/选项指定后端时退回全部配置后端（与原非交互实现一致）。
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

        // 任务元信息（原版在 `process()` 里从消息补上，不在 builder 内）。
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

/// 把执行器挂到 AppState（`/test` 等指令经它从「未接入」切到真实执行）。
pub fn install_task_executor(
    state: &AppState,
    registry: Arc<ConnectionRegistry>,
    tg_client: Option<grammers_client::Client>,
) {
    let config = state.config();
    // 接上进度文本出口（`CronHub::edit_queue`）：否则任务跑起来也没有任何进度编辑。
    // 接上真实结果清洗（`ResultCleaner`）：否则延迟列没有 `ms`、速度不换算、
    // 「每秒速度」不缩放 → 绘图色块全错。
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
    state.set_task_executor(Arc::new(MiaoSpeedTaskExecutor {
        service: Arc::new(service),
    }));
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

    /// GAP-012：位置参数过滤器 `/test <url> <include> <exclude>` 落到 runtime。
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

    /// GAP-012：命令选项 `?include=` / `?exclude=` 也落到 runtime。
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
}
