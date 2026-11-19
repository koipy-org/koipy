//! 任务类指令：`/test` `/analyze` `/topo` `/speed` `/uspeed` `/invite` `/re`。
//!
//! 对应 Python `test.py` / `repeat.py` / `invite.py`。
//!
//! 依赖缺口：任务执行需要订阅拉取（SUB-01）、Clash 清洗（SUB-03）、
//! miaospeed 调度（MS-01~04）、队列与实时进度（TG-05）、选择器按钮（TG-04）。
//! 参数与选项解析直接复用 `koipy_core::cleaner::parse_command_option`
//! （已通过 Python oracle 差分，见 `utils/tests/cleaner_differential.rs`），
//! 执行体回明确的未接入应答；任务提交接口以 [`TaskExecutor`] 预留。

use super::getargs;
use crate::command::{Action, MessageContext};
use crate::miaospeed::task_builder::{TaskDocument, TaskInvocation, TaskRequestBuilder};
use crate::miaospeed::task_types::new_task_id;
use crate::query::{
    SelectionCache, TaskFlowStage, script_names, script_selector_buttons_initial, slave_multi_selector_buttons,
    slave_selector_buttons, sort_selector_buttons, visible_slaves,
};
use crate::state::AppState;

/// 任务执行链路未接入时的统一应答。
pub const TASK_NOT_INTEGRATED: &str = "❌任务执行链路尚未接入，请稍后再试";

/// 邀请命令的占位订阅地址：真正的地址由被邀请方在 `invite_pass` 里提供，
/// 这里只是让任务构造器通过「必须有订阅源」的校验。
const INVITE_PLACEHOLDER_URL: &str = "https://invite.invalid/pending";

/// 一次任务的执行计划：请求骨架 + 回执文案。
///
/// 真正的 I/O（订阅拉取、miaospeed 执行、出图、发送）在 telegram 层完成——
/// 只有它持有 client，也只有它能编辑「bot 自己那条消息」（原版同样如此）。
#[derive(Debug, Clone)]
pub struct TaskPlan {
    pub request: crate::miaospeed::task_types::TaskRequest,
    pub reply_text: String,
}

/// 任务执行接口（MS-03/04 的真实实现）。
///
/// - [`TaskExecutor::plan`]：把指令解析成任务请求（纯计算，同步）；
/// - [`TaskExecutor::execute`]：跑一次任务（异步）。
pub trait TaskExecutor: Send + Sync {
    fn plan(
        &self,
        ctx: &MessageContext,
        state: &AppState,
        command: &str,
        args: &[String],
        options: &serde_json::Value,
    ) -> Result<TaskPlan, String>;

    fn execute<'a>(
        &'a self,
        request: &'a mut crate::miaospeed::task_types::TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<crate::miaospeed::task_types::TaskResult, String>>;

    /// 带进度观察者执行（guest 内联模式用：进度要编辑到内联消息上）。
    ///
    /// 默认实现忽略观察者 —— 只有真正的 miaospeed 执行器会把它接进客户端。
    fn execute_with_observer<'a>(
        &'a self,
        request: &'a mut crate::miaospeed::task_types::TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
        observer: Option<crate::miaospeed::client::SharedObserver>,
    ) -> futures_util::future::BoxFuture<'a, Result<crate::miaospeed::task_types::TaskResult, String>> {
        let _ = observer;
        self.execute(request, app_version, invoker)
    }

    /// 带自定义「进度出口」执行（guest 内联模式：单/多后端都把进度编辑到内联消息）。
    ///
    /// 默认实现忽略出口 —— 只有真正的 miaospeed 执行器会把它接进客户端。
    fn execute_with_sink<'a>(
        &'a self,
        request: &'a mut crate::miaospeed::task_types::TaskRequest,
        app_version: &'a str,
        invoker: &'a str,
        sink: Option<std::sync::Arc<dyn crate::miaospeed::progress::ProgressSink>>,
    ) -> futures_util::future::BoxFuture<'a, Result<crate::miaospeed::task_types::TaskResult, String>> {
        let _ = sink;
        self.execute(request, app_version, invoker)
    }
}

/// `/test` `/analyze` `/topo` `/speed` `/uspeed` 的框架 handler。
///
/// 对应原版 `task.py::process()` 的四步交互：
/// 1. `build(enforce_rule_owner=False, materialize=False)` 构造请求骨架；
/// 2. 把请求与选择状态写入 `ACCEPT_CACHE`（键 `chat:msg`）；
/// 3. 按优先级产出选择器页面：无后端 → 选后端；无排序 → 选排序；无脚本 → 选脚本；
/// 4. 三者齐备 → 直接提交（[`Action::SubmitTask`]）。
///
/// 选择器的后续回调（翻页/勾选/确认）在 telegram 层的 callback 处理里完成，
/// 最终经 [`crate::telegram::run_selected_task_job`] 执行。
pub fn task_stub(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    let command = crate::command::parse_invocation(&ctx.text)
        .map(|inv| inv.name)
        .unwrap_or_default();
    let command_token = args.first().cloned().unwrap_or_else(|| format!("/{command}"));
    let options = koipy_core::cleaner::parse_command_option(&command_token);

    // 邀请命令的订阅地址要等**被邀请方**在 `invite_pass` 里提供（原版
    // `task.py::process_invite` 只做 `process_cmd`，完全不碰 URL）。这里先塞一个
    // 占位地址让 builder 通过，真正执行前 `invite_pass` 会覆盖 `task.url`/`task.site`。
    let is_invite = command.starts_with("invite");
    let mut args = args;
    if is_invite {
        // 必须插在**第一个位置参数**：构造器只把 `arguments[0]` 当订阅源。
        args.insert(1.min(args.len()), INVITE_PLACEHOLDER_URL.to_string());
    }

    if state.task_executor().is_none() {
        return vec![Action::plain(TASK_NOT_INTEGRATED)];
    }

    let config = state.config();
    let language = state.language();

    let reply_document = ctx
        .reply_to_message_id
        .and_then(|message_id| crate::cache::reply_document_id(ctx.chat_id, message_id));
    let invocation = TaskInvocation {
        actor_id: ctx.sender_id,
        command: command.clone(),
        arguments: args.iter().skip(1).cloned().collect(),
        options: options.clone(),
        text: ctx.text.clone(),
        // 被回复消息的文本由 telegram 层按需取回（原版 `guess_text`），
        // 缺位置参数时用作订阅地址兜底。
        reply_text: ctx.reply_text.clone(),
        document: reply_document.map(|id| TaskDocument {
            file_id: Some(id.to_string()),
            file_unique_id: None,
        }),
    };

    // 1) build(materialize=False)：只构造骨架，不落测项/后端（由选择器决定）。
    let builder = TaskRequestBuilder::new(&config, &language);
    let mut result = match builder.build_with(&invocation, None, false, false) {
        Ok(result) => result,
        Err(err) => return vec![Action::ephemeral(err.to_string(), 10)],
    };

    // 2) 位置规则的归属校验（非管理员时必须本人拥有，否则回 rule3）。
    let actor = ctx.sender_id.unwrap_or(-1);
    if let Some(rule) = &result.resolution.positional_rule
        && !crate::filters::is_admin_actor(&config.admin, actor, ctx.sender_username.as_deref())
        && rule.owner != Some(actor)
    {
        return vec![Action::plain(super::lang_text(state, "rule3"))];
    }

    // 3) 目标消息 = 被回复的消息（没有则本条）；缓存键用指令消息本身（`gen_key`）。
    let target_id = ctx.reply_to_message_id.unwrap_or(ctx.message_id) as i64;
    let msg_key = format!("{}:{}", ctx.chat_id, ctx.message_id);

    let mut request = std::mem::take(&mut result.request);
    request.task.taskID = new_task_id();
    request.task.messageID = Some(target_id);
    request.task.chatID = Some(ctx.chat_id);
    let params: Vec<serde_json::Value> = args.iter().cloned().map(serde_json::Value::String).collect();
    request
        .task
        .addons
        .insert("start_params".to_string(), serde_json::Value::Array(params));

    if request.task.site.is_empty() {
        return vec![Action::plain(super::lang_text(state, "parse_task_name"))];
    }

    let mut entry = SelectionCache {
        request: Some(request),
        ..Default::default()
    };
    if !result.selected_items.is_empty() {
        entry.selected = result.selected_items.iter().cloned().collect();
    }
    if !result.slave_ids.is_empty() {
        entry.slaves = result.slave_ids.clone();
        entry.slave = Some(result.slave_ids[0].clone());
    }
    if let Some(sort) = entry.request.as_ref().and_then(|r| r.runtime.sort.clone()) {
        entry.sort = Some(sort);
    }

    // 4) 邀请分支（原版 `test.py::task_handler` 的 `startswith("invite")`
    //    → `task.py::process_invite`）：与普通任务只差最后一步 —— 不直接提交，
    //    而是回深链键盘 + 建邀请会话。
    if is_invite {
        // 同一目标已在邀请队列中 → 回 `invite_18`（原版 `if msg_key in ACCEPT_CACHE`）。
        if state.selection_cache(&msg_key).is_some_and(|cached| cached.invite) {
            return vec![Action::plain(super::lang_text(state, "invite_18"))];
        }
        entry.invite = true;
        entry.invite_target_uid = Some(ctx.reply_to_sender_id.unwrap_or(actor));
        if let Some(request) = entry.request.as_mut() {
            request
                .task
                .addons
                .insert("is_invite".to_string(), serde_json::Value::Bool(true));
        }
        // 非 user：邀请屏蔽测速时长/实时，隐藏节点不给邀请测（原版 `process_invite`）。
        if !crate::filters::is_user_actor(&config.user, actor, ctx.sender_username.as_deref()) {
            if let Some(request) = entry.request.as_mut() {
                request.runtime.duration = None;
                request.runtime.realtime = false;
            }
            if let Some(slave_id) = entry.slave.clone()
                && hidden_slave(&config, &slave_id)
            {
                entry.slave = None;
            }
        }
    }

    // 5) 按优先级决定下一步。
    //
    // 邀请是特例：原版 `process_invite` 只有 **slave → sort → `Invite().invite`** 两步，
    // 测项由 `invite_pass` 里的 `get_invite_item(type)` 决定，**从不进脚本页**。
    let stage = if is_invite {
        if entry.slave.is_none() {
            TaskFlowStage::Slave
        } else if entry.sort.is_none() {
            TaskFlowStage::Sort
        } else {
            TaskFlowStage::Submit
        }
    } else {
        entry.flow_stage()
    };
    if stage == TaskFlowStage::Submit {
        if is_invite {
            // 请求已齐备，交给 telegram 层发深链键盘并建会话。
            state.set_selection_cache(&msg_key, entry);
            return vec![Action::InviteStart {
                target_chat_id: ctx.chat_id,
                target_message_id: target_id as i32,
                target_user_id: ctx.reply_to_sender_id.unwrap_or(actor),
                owner_id: actor,
                owner_name: ctx.sender_username.clone().unwrap_or_else(|| actor.to_string()),
            }];
        }
        // 三者齐备：原版 `ScriptSelector.ok` 直接提交（无选择器消息可删）。
        return vec![Action::SubmitTask { command, args, options }];
    }
    let actions = match stage {
        TaskFlowStage::Slave => need_slave(state, &config, &language, ctx, &entry),
        TaskFlowStage::Sort => vec![Action::keyboard(
            super::lang_text(state, "sort_select"),
            sort_selector_buttons(&language),
        )],
        TaskFlowStage::Script => {
            let raw = script_names(&config);
            vec![Action::keyboard(
                super::lang_text(state, "script_select"),
                script_selector_buttons_initial(&language, &raw, &entry.selected, 1),
            )]
        }
        TaskFlowStage::Submit => unreachable!("Submit 已在上面提前返回"),
    };
    // 原版在进入选择页之前就把请求写回 ACCEPT_CACHE。
    state.set_selection_cache(&msg_key, entry);
    actions
}

/// 配置里该后端是否标记 `hidden`（原版 `s.hidden`；邀请时隐藏节点不参与）。
fn hidden_slave(config: &koipy_core::config::KoiConfig, id: &str) -> bool {
    config.slaveConfig.slaves.as_ref().is_some_and(|slaves| {
        slaves.iter().any(|slave| {
            slave.get("id").and_then(serde_yaml::Value::as_str) == Some(id)
                && slave
                    .get("hidden")
                    .and_then(serde_yaml::Value::as_bool)
                    .unwrap_or(false)
        })
    })
}

/// 对应原版 `task.py::need_slave`：没有可用后端时回 `slave_not_found`；
/// `task.creator` 属于 `CONFIG.user` 时用多选后端，否则用单选后端。
fn need_slave(
    state: &AppState,
    config: &koipy_core::config::KoiConfig,
    language: &koipy_core::localization::LanguagePack,
    ctx: &MessageContext,
    entry: &SelectionCache,
) -> Vec<Action> {
    if config.slaveConfig.slaves.as_ref().is_none_or(|s| s.is_empty()) {
        return vec![Action::plain(super::lang_text(state, "slave_not_found"))];
    }
    let visible = visible_slaves(config);
    let creator_is_user = crate::filters::is_user_actor(
        &config.user,
        ctx.sender_id.unwrap_or(-1),
        ctx.sender_username.as_deref(),
    );
    if !creator_is_user {
        vec![Action::keyboard(
            super::lang_text(state, "slave_select"),
            slave_selector_buttons(language, &visible, 1),
        )]
    } else {
        let selected: std::collections::BTreeSet<String> = entry.slaves.iter().cloned().collect();
        vec![Action::keyboard(
            super::lang_text(state, "slave_multi_select"),
            slave_multi_selector_buttons(language, &visible, &selected, 1),
        )]
    }
}

/// `/re` —— 快速重测（原版 `repeat.py::repeat_task`）。
///
/// 从 `SLAVE_REQ_CACHE[creator]` 取出**上一次**的任务请求，`clone_new_task()`
/// （换新任务 ID）后按指令选项覆盖 runtime，再重新解析订阅地址，最后原样提交
/// （[`Action::SubmitPreparedTask`]）。
///
/// 缓存里没有记录时回 `error_7`（原版同）。
pub fn repeat_task(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let actor = ctx.sender_id.unwrap_or(-1);
    let Some(cached) = crate::cache::load_slave_request(actor) else {
        return vec![Action::plain(super::lang_text(state, "error_7"))];
    };

    let config = state.config();
    let args = getargs(&ctx.text, ' ');
    let options = koipy_core::cleaner::parse_command_option(args.first().map(String::as_str).unwrap_or(""));
    let opt_str = |key: &str| {
        options
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    // 原版 `slavereq.clone()`：独立执行副本，换新任务 ID。
    let mut request = cached.clone_new_task();

    // include/exclude 的三个来源：位置参数 > 命令选项；被回复消息只在前面为空时补位。
    let mut maybe_url = args.get(1).cloned().unwrap_or_default();
    let mut include = if args.len() > 2 {
        args[2].clone()
    } else {
        opt_str("include")
    };
    let mut exclude = if args.len() > 3 {
        args[3].clone()
    } else {
        opt_str("exclude")
    };
    if let Some(reply) = ctx.reply_text.as_deref() {
        let targs = getargs(reply, ' ');
        if let Some(url) = targs.get(1) {
            maybe_url = url.clone();
        }
        if include.is_empty() {
            include = targs.get(2).cloned().unwrap_or_default();
        }
        if exclude.is_empty() {
            exclude = targs.get(3).cloned().unwrap_or_default();
        }
    }
    if !include.is_empty() {
        request.runtime.includeFilter = include;
    }
    if !exclude.is_empty() {
        request.runtime.excludeFilter = exclude;
    }

    if let Some(sort) = options.get("sort").and_then(serde_json::Value::as_str) {
        request.runtime.sort = Some(sort.to_string());
    }
    let slaves: Vec<koipy_core::config::model::MiaoSpeedSlave> = config
        .slaveConfig
        .parsed_slaves()
        .iter()
        .filter_map(crate::miaospeed::task_types::miaospeed_slave)
        .cloned()
        .collect();
    if let Some(ids) = options.get("slaves").and_then(serde_json::Value::as_array) {
        let ids: Vec<String> = ids
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect();
        if !ids.is_empty() {
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            request.set_slave(&refs, &slaves, None);
        }
    } else if let Some(slave) = options.get("slave").and_then(serde_json::Value::as_str) {
        request.set_slave(&[slave], &slaves, None);
    }
    if let Some(v) = options.get("duration").and_then(serde_json::Value::as_i64) {
        request.runtime.duration = Some(v);
    }
    if let Some(v) = options.get("thread").and_then(serde_json::Value::as_i64) {
        request.runtime.speedThreads = Some(v);
    }
    if let Some(v) = options.get("output").and_then(serde_json::Value::as_str) {
        request.runtime.output = Some(v.to_string());
    }
    if let Some(v) = options.get("realtime").and_then(serde_json::Value::as_bool) {
        request.runtime.realtime = v;
    }
    if let Some(v) = options.get("nocvt").and_then(serde_json::Value::as_bool) {
        request.runtime.disableSubCvt = v;
    }

    // 订阅地址：URL 优先，否则按规则名（规则归属非管理员时必须本人所有）。
    let subcvt = if request.runtime.disableSubCvt {
        None
    } else {
        Some(&config.subconverter)
    };
    let parsed_url = koipy_core::cleaner::parse_url(&maybe_url, subcvt);
    let rule = config
        .rules
        .iter()
        .find(|r| r.name.as_deref() == Some(maybe_url.as_str()));
    if let Some(rule) = rule {
        let is_owner = rule.owner == Some(actor)
            || crate::filters::is_admin_actor(&config.admin, actor, ctx.sender_username.as_deref());
        if !is_owner {
            return Vec::new();
        }
    }
    if let Some(url) = parsed_url {
        request.task.site = koipy_core::cleaner::parse_site(&maybe_url);
        request.task.url = url;
    } else if let Some(rule) = rule {
        request.task.url = rule.url.clone().unwrap_or_default();
        request.task.site = rule.name.clone().unwrap_or_default();
    }

    request.task.messageID = Some(ctx.message_id as i64);
    request.task.chatID = Some(ctx.chat_id);
    vec![Action::SubmitPreparedTask {
        request: Box::new(request),
    }]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::{AppState, builtin_language};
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

    /// 邀请是特例：只有 **后端 + 排序** 两步，齐了就直接出深链键盘，
    /// **不进脚本页**（原版 `process_invite` 的 slave → sort → `Invite().invite`）。
    #[test]
    fn invite_skips_script_stage_and_starts_invite() {
        let st = state_with_slaves(0);
        let actions = task_stub(&ctx_at("/invite?slave=local&sort=订阅原序 test", 23, 1), &st);
        assert!(
            matches!(&actions[0], Action::InviteStart { .. }),
            "有后端+排序后应直接出深链，实际: {actions:?}"
        );
    }

    /// 邀请会话按被回复的用户建键，未回复时才落到发起人自己。
    #[test]
    fn invite_session_targets_replied_user() {
        let st = state_with_slaves(0);
        let mut c = ctx_at("/invite?slave=local&sort=订阅原序 test", 24, 1);
        c.chat_kind = ChatKind::Group;
        c.reply_to_message_id = Some(41);
        c.reply_to_sender_id = Some(777);
        let actions = task_stub(&c, &st);
        match &actions[0] {
            Action::InviteStart {
                target_user_id,
                owner_id,
                ..
            } => {
                assert_eq!(*target_user_id, 777);
                assert_eq!(*owner_id, 2);
            }
            other => panic!("应直接出深链，实际: {other:?}"),
        }
    }

    #[test]
    fn task_stub_replies_not_integrated() {
        let st = AppState::new(KoiConfig::default(), builtin_language());
        let actions = task_stub(&ctx("/test https://a.b/sub"), &st);
        assert_eq!(actions.len(), 1);
    }

    /// `/invite` 没有订阅地址时**不应**报 `parse_url_err`（地址由被邀请方提供），
    /// 而是继续走后端/排序/深链流程。
    #[test]
    fn invite_command_does_not_require_subscription_url() {
        let st = state_with_slaves(0);
        let actions = task_stub(&ctx_at("/invite test", 21, 1), &st);
        assert_eq!(actions.len(), 1, "实际: {actions:?}");
        match &actions[0] {
            Action::Reply { text, .. } | Action::ReplyKeyboard { text, .. } => {
                assert!(
                    !text.contains("无法从消息的参数中获取到订阅"),
                    "邀请不应要求订阅地址: {text}"
                );
            }
            Action::InviteStart { .. } => {}
            other => panic!("意料之外的动作: {other:?}"),
        }
    }

    /// 回复文档 → 请求来源为 `tg://<document_id>`。
    #[test]
    fn reply_document_supplies_tg_source() {
        let st = state_with_slaves(0);
        crate::cache::store_reply_document(8_001, 99, 123_456);
        let mut c = ctx_at("/test?slave=local&sort=订阅原序", 8_001, 1);
        c.reply_to_message_id = Some(99);

        let actions = task_stub(&c, &st);
        assert!(!actions.is_empty());
        let cached = st.selection_cache("8001:1").expect("选择阶段应写入缓存");
        let request = cached.request.expect("请求应存在");
        assert_eq!(request.task.url, "tg://123456");
        assert_eq!(request.task.messageID, Some(99));
    }

    /// 回复文档时，位置参数仍按 include/exclude 顺序生效。
    #[test]
    fn reply_document_keeps_positional_filters() {
        let st = state_with_slaves(0);
        crate::cache::store_reply_document(8_002, 99, 123_457);
        let mut c = ctx_at("/test?slave=local&sort=订阅原序 HK JP", 8_002, 1);
        c.reply_to_message_id = Some(99);

        let actions = task_stub(&c, &st);
        assert!(!actions.is_empty());
        let cached = st.selection_cache("8002:1").expect("选择阶段应写入缓存");
        let request = cached.request.expect("请求应存在");
        assert_eq!(request.task.url, "tg://123457");
        assert_eq!(request.runtime.includeFilter, "HK");
        assert_eq!(request.runtime.excludeFilter, "JP");
    }

    /// 缓存里没有记录 → 回 `error_7`。
    #[test]
    fn repeat_task_without_cache_replies_error7() {
        let st = AppState::new(KoiConfig::default(), builtin_language());
        let mut c = ctx("/re");
        c.sender_id = Some(987_654); // 唯一 ID，避免命中其它用例写过的全局缓存
        let actions = repeat_task(&c, &st);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Action::Reply { text, .. } => assert!(text.contains("无法找到您的测试数据"), "实际: {text}"),
            other => panic!("应为文本回复，实际 {other:?}"),
        }
    }

    /// 缓存里有请求 → 克隆（换新任务 ID）后提交。
    #[test]
    fn repeat_task_submits_cached_request() {
        let st = AppState::new(KoiConfig::default(), builtin_language());
        let mut cached = crate::miaospeed::task_types::TaskRequest::default();
        cached.task.taskID = "old-id".to_string();
        cached.task.creator = Some(2);
        cached.task.url = "https://a.b/sub".to_string();
        cached.task.site = "a.b".to_string();
        crate::cache::store_slave_request(2, &cached);

        let actions = repeat_task(&ctx("/re"), &st);
        match &actions[0] {
            Action::SubmitPreparedTask { request } => {
                assert_eq!(request.task.url, "https://a.b/sub");
                assert_ne!(request.task.taskID, "old-id", "clone_new_task 应换新任务 ID");
                assert_eq!(request.task.chatID, Some(1));
            }
            other => panic!("应为 SubmitPreparedTask，实际 {other:?}"),
        }
    }

    /// 选项解析复用 core 的 oracle 差分实现；这里做冒烟确认字段可达。
    #[test]
    fn options_flow_through_core_parser() {
        let opt = koipy_core::cleaner::parse_command_option("/test?output=json&include=US&thread=8&sort=as");
        assert_eq!(opt["output"], "json");
        assert_eq!(opt["include"], "US");
        assert_eq!(opt["thread"], 8);
        assert_eq!(opt["sort"], "平均速度升序");
    }

    /// TaskExecutor 接口可以被实现并装箱；`plan` 失败时由 telegram 层回文本。
    #[test]
    fn task_executor_plans_and_executes() {
        struct Noop;
        impl TaskExecutor for Noop {
            fn plan(
                &self,
                _ctx: &MessageContext,
                _state: &AppState,
                _command: &str,
                _args: &[String],
                _options: &serde_json::Value,
            ) -> Result<TaskPlan, String> {
                Err("noop".to_string())
            }

            fn execute<'a>(
                &'a self,
                _request: &'a mut crate::miaospeed::task_types::TaskRequest,
                _app_version: &'a str,
                _invoker: &'a str,
            ) -> futures_util::future::BoxFuture<'a, Result<crate::miaospeed::task_types::TaskResult, String>>
            {
                Box::pin(async { Ok(crate::miaospeed::task_types::TaskResult::default()) })
            }
        }
        let executor: Box<dyn TaskExecutor> = Box::new(Noop);
        let st = AppState::new(KoiConfig::default(), builtin_language());
        assert!(
            executor
                .plan(&ctx("/test"), &st, "test", &[], &serde_json::Value::Null)
                .is_err()
        );
    }

    /// 未登记执行器时回「未接入」。
    #[test]
    fn task_stub_returns_not_integrated_without_executor() {
        let st = AppState::new(KoiConfig::default(), builtin_language());
        let actions = task_stub(&ctx("/test https://a.b/sub"), &st);
        assert_eq!(actions, vec![Action::plain(TASK_NOT_INTEGRATED)]);
    }

    // ---- 四步交互流程 ----

    /// 最小可用的 Noop 执行器（只为让 `task_stub` 走真实分支）。
    struct Noop;
    impl TaskExecutor for Noop {
        fn plan(
            &self,
            _ctx: &MessageContext,
            _state: &AppState,
            _command: &str,
            _args: &[String],
            _options: &serde_json::Value,
        ) -> Result<TaskPlan, String> {
            Err("noop".to_string())
        }

        fn execute<'a>(
            &'a self,
            _request: &'a mut crate::miaospeed::task_types::TaskRequest,
            _app_version: &'a str,
            _invoker: &'a str,
        ) -> futures_util::future::BoxFuture<'a, Result<crate::miaospeed::task_types::TaskResult, String>> {
            Box::pin(async { Ok(crate::miaospeed::task_types::TaskResult::default()) })
        }
    }

    fn state_with_slaves(msg_id: i32) -> AppState {
        let mut config = KoiConfig::default();
        config.slaveConfig.slaves = Some(vec![
            serde_yaml::from_str("type: miaospeed\nid: local\naddress: 127.0.0.1:8765\ntoken: t\ncomment: 本地\n")
                .unwrap(),
        ]);
        let st = AppState::new(config, builtin_language());
        st.set_task_executor(std::sync::Arc::new(Noop));
        // 键空间唯一，避免全局 ACCEPT_CACHE 与其它用例串味。
        let _ = msg_id;
        st
    }

    fn ctx_at(text: &str, chat_id: i64, message_id: i32) -> MessageContext {
        MessageContext {
            chat_id,
            sender_id: Some(2),
            sender_username: None,
            message_id,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn first_keyboard(actions: &[Action]) -> (&str, &Vec<Vec<crate::query::InlineButton>>) {
        match &actions[0] {
            Action::ReplyKeyboard { text, buttons, .. } => (text.as_str(), buttons),
            other => panic!("应为带键盘的回复，实际 {other:?}"),
        }
    }

    /// 没有可用后端 → `slave_not_found`。
    #[test]
    fn task_stub_without_slaves_reports_not_found() {
        let st = AppState::new(KoiConfig::default(), builtin_language());
        st.set_task_executor(std::sync::Arc::new(Noop));
        let actions = task_stub(&ctx_at("/test https://a.b/sub", 10, 1), &st);
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::Reply { .. }));
    }

    /// 无后端选择 → 后端选择页（普通用户单选）。
    #[test]
    fn task_stub_shows_slave_selector() {
        let st = state_with_slaves(1);
        let actions = task_stub(&ctx_at("/test https://a.b/sub", 11, 1), &st);
        let (text, buttons) = first_keyboard(&actions);
        assert_eq!(text, st.language().get("slave_select").unwrap());
        assert_eq!(buttons[0][0].callback_data, "/api/gsid?c=local");
        // 缓存已写入，且 request 已落盘
        let entry = st.selection_cache("11:1").expect("应写入 ACCEPT_CACHE");
        assert!(entry.request.is_some());
        assert!(entry.slave.is_none());
    }

    /// 有后端、无排序 → 排序页。
    #[test]
    fn task_stub_shows_sort_selector() {
        let st = state_with_slaves(2);
        // 选项挂在命令令牌上（对应原版 `parse_command_option(tgargs[0])`）。
        let actions = task_stub(&ctx_at("/test?slave=local https://a.b/sub", 12, 1), &st);
        let (text, _) = first_keyboard(&actions);
        assert_eq!(text, st.language().get("sort_select").unwrap());
        let entry = st.selection_cache("12:1").expect("应写入 ACCEPT_CACHE");
        assert_eq!(entry.slave.as_deref(), Some("local"));
        assert!(entry.sort.is_none());
    }

    /// 有后端、有排序、无脚本 → 脚本选择页。
    #[test]
    fn task_stub_shows_script_selector() {
        let st = state_with_slaves(3);
        let actions = task_stub(&ctx_at("/test?slave=local&sort=origin https://a.b/sub", 13, 1), &st);
        let (text, _) = first_keyboard(&actions);
        assert_eq!(text, st.language().get("script_select").unwrap());
        let entry = st.selection_cache("13:1").expect("应写入 ACCEPT_CACHE");
        assert!(entry.sort.is_some());
        assert!(entry.selected.is_empty());
    }

    /// 三者齐备（analyze 预设测项 + 选项指定后端） → 直接提交。
    #[test]
    fn task_stub_submits_when_complete() {
        let st = state_with_slaves(4);
        let actions = task_stub(&ctx_at("/analyze?slave=local https://a.b/sub", 14, 1), &st);
        assert!(
            matches!(&actions[0], Action::SubmitTask { .. }),
            "应直接提交，实际 {actions:?}"
        );
    }

    /// `/topo` 有内置预设（GEOIP 测项 + 订阅原序）→ 指定后端后**直接提交**，
    /// 不弹测试项（脚本）选择器。原版 `BUILTIN_TASK_PROFILES["topo"]` 即如此。
    #[test]
    fn topo_submits_without_item_selector() {
        let st = state_with_slaves(5);
        let actions = task_stub(&ctx_at("/topo?slave=local https://a.b/sub", 16, 1), &st);
        assert!(
            matches!(&actions[0], Action::SubmitTask { .. }),
            "/topo 应直接提交（预设测项），实际 {actions:?}"
        );
    }

    /// `/test` 没有预设测项 → 后端与排序齐备后进入**测试项（脚本）选择页**。
    #[test]
    fn test_shows_item_selector() {
        let st = state_with_slaves(6);
        let actions = task_stub(&ctx_at("/test?slave=local&sort=origin https://a.b/sub", 17, 1), &st);
        let (text, _) = first_keyboard(&actions);
        assert_eq!(text, st.language().get("script_select").unwrap());
        let entry = st.selection_cache("17:1").expect("应写入 ACCEPT_CACHE");
        assert!(entry.selected.is_empty(), "/test 不应有预设测项");
    }

    /// 规则的 `script` 能覆盖预设 → 指定规则时**不弹测试项选择器**（原版
    /// `_resolve_items_and_slaves` 里 `if rule.script: selected_items = rule.script`）。
    #[test]
    fn rule_script_overrides_item_selector() {
        let config = KoiConfig::from_yaml_str(
            "slaveConfig:\n  slaves:\n    - type: miaospeed\n      id: local\n      address: 127.0.0.1:8765\n      token: t\n      comment: 本地\n\
             rules:\n  - name: myrule\n    url: https://a.b/sub\n    script:\n      - TEST_PING_RTT\n    slaveid:\n      - local\n    owner: 2\n    runtime:\n      sort: origin\n",
        )
        .expect("配置解析失败");
        let st = AppState::new(config, builtin_language());
        st.set_task_executor(std::sync::Arc::new(Noop));

        let actions = task_stub(&ctx_at("/test myrule", 18, 1), &st);
        assert!(
            matches!(&actions[0], Action::SubmitTask { .. }),
            "规则给了 script + slaveid + sort，应直接提交，实际 {actions:?}"
        );
    }

    /// `task.creator` 属于 `CONFIG.user` 时用多选后端选择器。
    #[test]
    fn task_stub_uses_multi_selector_for_user() {
        let mut config = KoiConfig {
            user: vec![serde_yaml::Value::Number(2.into())],
            ..KoiConfig::default()
        };
        config.slaveConfig.slaves = Some(vec![
            serde_yaml::from_str("type: miaospeed\nid: local\naddress: 127.0.0.1:8765\ntoken: t\ncomment: 本地\n")
                .unwrap(),
        ]);
        let st = AppState::new(config, builtin_language());
        st.set_task_executor(std::sync::Arc::new(Noop));
        let actions = task_stub(&ctx_at("/test https://a.b/sub", 15, 1), &st);
        let (text, buttons) = first_keyboard(&actions);
        assert_eq!(text, st.language().get("slave_multi_select").unwrap());
        // 末行 Cancel + OKMulti
        let last = buttons.last().unwrap();
        assert_eq!(last[0].callback_data, crate::query::Api::CANCEL);
        assert_eq!(last[1].callback_data, crate::query::Api::SLAVE_MULTI_OK);
    }
}
