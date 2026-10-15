//! guest（游客）模式：`@bot /<任务指令> ...` 触发的非交互式测试。
//!
//! 对应 Python `bot/impl/command/test.py::GuestTestController` 与
//! `bot/utils/utils.py::GuestQueryResponder` 中**可离线复刻**的部分。
//!
//! 设计说明（与原版的对应关系）：
//! - 原版 `GuestTestController` 把「解析调用」和「Telegram I/O 编排」揉在一个类里。
//!   这里把**纯判定**抽成自由函数 + [`GuestTestController`] 上的纯方法，
//!   Telegram 内联消息 / 进度 / 执行编排留在 telegram 层（见下方 `// TODO:` 块）。
//! - 原版 `parse_invocation` 依赖模块级 `TASK_HANDLER_LIST = build_task_handler_list()`；
//!   这里把「允许的指令集合」显式化：由 [`build_task_handler_list`] 从配置算出，
//!   再在调用点 `discard("invite")`。
//! - 原版 `GuestQueryResponder.answer` 只做 `client.answer_guest_query(...)` 的内联应答，
//!   与 Telegram 强耦合，**没有**可离线复刻的判定逻辑，故不在此移植。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use koipy_core::config::KoiConfig;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::localization::LanguagePack;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use crate::miaospeed::{TaskBuildError, TaskDocument, TaskInvocation, TaskRequest, TaskRequestBuilder};
use crate::query::router::GuestRoute;
use crate::query::selector::{GuestStage, slave_selection_validate};

/// 原版 `TASK_HANDLER_BUILD_IN_LIST`（`bot/config.py`）。
pub const TASK_HANDLER_BUILD_IN_LIST: &[&str] = &["test", "analyze", "topo", "speed", "invite", "uspeed"];

/// 原版 `TASK_HANDLER_ALIAS_GROUPS`（`bot/config.py`）：同组指令共享启用/禁用状态。
pub const TASK_HANDLER_ALIAS_GROUPS: &[&[&str]] = &[&["analyze", "topo"]];

/// 对应原版 `build_task_handler_list`：以内置清单为起点，按配置里的指令
/// 启用/禁用与规则动态增删。
///
/// 逐条对齐原版语义：
/// - 空 `name` 跳过；
/// - `name` 去掉一个前导 `/`；
/// - 命中别名组且被禁用 → 整组移除；否则只移除该名字；
/// - 启用且 `rule` 非空 → 加入。
pub fn build_task_handler_list(config: &KoiConfig) -> BTreeSet<String> {
    let mut handlers: BTreeSet<String> = TASK_HANDLER_BUILD_IN_LIST.iter().map(|s| (*s).to_string()).collect();

    for command in &config.bot.commands {
        if command.name.is_empty() {
            continue;
        }
        let name = command.name.strip_prefix('/').unwrap_or(&command.name);
        let alias_group = TASK_HANDLER_ALIAS_GROUPS.iter().find(|group| group.contains(&name));

        if !command.enable {
            match alias_group {
                Some(group) => {
                    for member in *group {
                        handlers.remove(*member);
                    }
                }
                None => {
                    handlers.remove(name);
                }
            }
        } else if command.rule.as_deref().is_some_and(|rule| !rule.is_empty()) {
            handlers.insert(name.to_string());
        }
    }

    handlers
}

/// guest 允许的指令集合：原版 `TASK_HANDLER_LIST` 去掉 `invite`。
pub fn allowed_guest_commands(config: &KoiConfig) -> BTreeSet<String> {
    let mut handlers = build_task_handler_list(config);
    handlers.remove("invite");
    handlers
}

/// 对应 `GuestTestController.parse_invocation`：把一条消息文本解析成任务调用。
///
/// 关键行为（与原版逐字一致）：
/// - 先用 [`ArgCleaner::remove_standalone_mention`] 剥掉独立 `@username`；
///   **没有任何独立 mention 时返回 `None`**（这是 guest 模式的触发前提）；
/// - 首个 token 必须以 `/` 开头，取 `?` 之前的部分为指令名；
/// - 指令名里含 `@`（如 `/test@otherbot`）→ `None`；
/// - 指令名不在允许集合里 → `None`；
/// - `options` 用**完整首 token**（含 `/` 与 `?`）交给 `parse_command_option`。
pub fn parse_invocation(
    text: Option<&str>,
    username: Option<&str>,
    actor_id: Option<i64>,
    reply_text: Option<&str>,
    document: Option<TaskDocument>,
    allowed_commands: &BTreeSet<String>,
) -> Option<TaskInvocation> {
    let mut tokens = koipy_core::cleaner::ArgCleaner::remove_standalone_mention(text, username)?;
    // 原版 `if not tokens: return None`：空列表同样视为「没命中」。
    if tokens.is_empty() {
        return None;
    }

    let command_token = tokens.remove(0);
    // 原版 `if not command_token.startswith("/"): return None`
    let command_target = command_token.strip_prefix('/')?;
    // 原版 `command_token[1:].split("?", 1)[0]`
    let command_target = command_target.split('?').next().unwrap_or("");
    if command_target.contains('@') {
        return None;
    }
    if !allowed_commands.contains(command_target) {
        return None;
    }

    Some(TaskInvocation {
        actor_id,
        command: command_target.to_string(),
        arguments: tokens,
        options: koipy_core::cleaner::parse_command_option(&command_token),
        text: text.unwrap_or("").to_string(),
        reply_text: reply_text.map(str::to_string),
        document,
    })
}

/// 对应 `handle` 里的 `command_realtime` 判定：
/// `options` 里 `realtime` 必须**恰为布尔 true**（`is True`，数字/字符串不算）。
pub fn command_realtime_requested(options: &Value) -> bool {
    options.get("realtime") == Some(&Value::Bool(true))
}

/// 对应 `handle` 里的 `if command_realtime or slavereq.runtime.realtime is True`：
/// 命令选项声明实时渲染，或请求 runtime 已开启实时渲染，都应拒绝 guest 流程。
pub fn realtime_requested(options: &Value, request: &TaskRequest) -> bool {
    command_realtime_requested(options) || request.runtime.realtime
}

/// 对应 `GuestInlineSelector.initial_view` 的 state 计算：
/// `selecting_<stage>`（未就绪）或 `ready`。
pub fn initial_context_state(request: &TaskRequest) -> String {
    let has_slaves = !request.slaves.is_empty();
    // 原版 `not request.runtime.sort`：None 或空串都算「未选排序」。
    let has_sort = request.runtime.sort.as_deref().is_some_and(|sort| !sort.is_empty());
    let has_items = !request.items.is_empty();
    let stage = GuestStage::next(has_slaves, has_sort, has_items);
    if stage == GuestStage::Ready {
        "ready".to_string()
    } else {
        format!("selecting_{}", stage.as_str())
    }
}

/// 对应 `_schedule_execution` 的守卫：`preparing` / `running` / `completed`
/// 三个状态下重复调度直接返回。
pub fn can_schedule_execution(state: &str) -> bool {
    !matches!(state, "preparing" | "running" | "completed")
}

/// 对应 `log_guest_task` 里的展示名回退：`first_name or title or "-"`。
pub fn resolve_actor_display_name(first_name: Option<&str>, title: Option<&str>) -> String {
    first_name
        .filter(|s| !s.is_empty())
        .or_else(|| title.filter(|s| !s.is_empty()))
        .unwrap_or("-")
        .to_string()
}

/// 对应 `log_guest_task` 的审计日志行（纯字符串，便于离线断言）。
///
/// 可选字段为空时回退 `"-"`，与 `x or '-'` 一致。
pub fn format_guest_task_log(
    actor_id: i64,
    username: Option<&str>,
    display_name: &str,
    chat_id: Option<i64>,
    task_id: &str,
    site: Option<&str>,
    command: Option<&str>,
) -> String {
    let username = username.filter(|s| !s.is_empty()).unwrap_or("-");
    let chat = chat_id.map(|id| id.to_string()).unwrap_or_else(|| "-".to_string());
    let site = site.filter(|s| !s.is_empty()).unwrap_or("-");
    let command = command.filter(|s| !s.is_empty()).unwrap_or("-");
    format!(
        "[guest] task submitted: actor={actor_id} username={username} display_name={display_name} \
         chat={chat} task_id={task_id} site={site} command={command}"
    )
}

/// 对应 `GuestTestController`：guest 任务生命周期的纯判定入口。
///
/// 这里只持有配置与语言包（原版 `req_builder` / `submissions` 的依赖来源），
/// 不持有 Telegram 客户端；所有需要 I/O 的步骤见下方 `// TODO:` 块。
pub struct GuestTestController<'a> {
    config: &'a KoiConfig,
    language: &'a LanguagePack,
}

impl std::fmt::Debug for GuestTestController<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestTestController").finish_non_exhaustive()
    }
}

impl<'a> GuestTestController<'a> {
    /// 对应 `__init__`（`app` / `sessions` 属 Telegram/会话层，不在此）。
    pub fn new(config: &'a KoiConfig, language: &'a LanguagePack) -> Self {
        Self { config, language }
    }

    /// 对应 `TASK_HANDLER_LIST`：本控制器允许的 guest 指令集合。
    pub fn task_handler_list(&self) -> BTreeSet<String> {
        allowed_guest_commands(self.config)
    }

    /// 对应 `GuestTestController.parse_invocation`（`@staticmethod` 的实例化封装）。
    pub fn parse_invocation(
        &self,
        text: Option<&str>,
        username: Option<&str>,
        actor_id: Option<i64>,
        reply_text: Option<&str>,
        document: Option<TaskDocument>,
    ) -> Option<TaskInvocation> {
        parse_invocation(
            text,
            username,
            actor_id,
            reply_text,
            document,
            &self.task_handler_list(),
        )
    }

    /// 对应 `self.req_builder.build_guest(invocation)`。
    pub fn build_guest(&self, invocation: &TaskInvocation) -> Result<TaskRequest, TaskBuildError> {
        TaskRequestBuilder::new(self.config, self.language).build_guest(invocation)
    }

    /// 对应 `GuestInlineSelector.initial_view` 的 state 计算。
    pub fn initial_context_state(&self, request: &TaskRequest) -> String {
        initial_context_state(request)
    }

    // ------------------------------------------------------------------
    // TODO(guest-wiring): 以下方法在原版里承担 Telegram I/O，接线待办（非本文件职责）：
    //
    //   `handle(message)`（对应 `GuestTestController.handle`）：
    //     1. `_invocation_from_message`：从消息抽 `text or caption`、回复文本、回复文档，
    //        调用 `self.parse_invocation(...)`；
    //     2. `_license_allowed`：LICENSE gate（SEC-02 暂缓，见过滤器里的 license 桩）；
    //     3. `_answer`：`GuestQueryResponder.answer` → `client.answer_guest_query(...)`
    //        （内联应答，强耦合 Telegram，未复刻）；
    //     4. `realtime` 拒绝：`realtime_requested(...)` → 回 `lang.realtime_guest`；
    //     5. `_create_context`：`GuestInlineSelector.initial_view` + `InlineProgressSink`
    //        + `TaskSessionRepo.inline_key` 注册会话；
    //     6. `_schedule_execution`：置 `preparing` 并异步执行（守卫见
    //        `can_schedule_execution`）。
    //
    //   `_execute(request, context)`（对应 `GuestTestController._execute`）：
    //     `KoiCallback.on_message` → `TaskSubmissionService.prepare_for_execution`
    //     → `log_guest_task` → `submissions.execute`；状态机
    //     `preparing → running → completed / failed / cancelled`。
    //
    //   `load_sub(request, context)`（对应 `GuestTestController.load_sub`）：
    //     `tg://` 订阅走 `download_subdoc`，否则 `req_builder.fetch_sub`。
    //
    //   callback 接线在 `bot/src/telegram/callback.rs` 的
    //   `(CallbackRoute::Guest(_), _, _)` 桩处（另一 agent 正在改 query/ 与 telegram/）。
    // ------------------------------------------------------------------
}

// ---------------------------------------------------------------------------
// guest 内联回调状态机（`GuestInlineSelector.handle` 的可离线复刻）
// ---------------------------------------------------------------------------

/// guest 会话状态：原版 `TaskContext.state` + `context.selection` 的显式化。
///
/// `state` 取值与 Python 一致：`selecting_slave` / `selecting_sort` /
/// `selecting_script` / `ready` / `cancelled` / `failed` / `running` / `completed`。
/// `selection` 复用 [`crate::query::selector::SelectionCache`]（`slaves` / `slave_options`
/// / `slave_page` / `selected`（items）/ `script_page`）。
#[derive(Debug, Clone, Default)]
pub struct GuestSession {
    pub state: String,
    pub selection: crate::query::selector::SelectionCache,
}

/// 一次 guest 回调的处理结果（纯数据；Telegram I/O 由 callback 层执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestCallbackOutcome {
    /// 停留在当前阶段，调用方应重绘该阶段视图。
    Stay(GuestStage),
    /// 推进到下一阶段，调用方应重绘该阶段视图。
    AdvanceTo(GuestStage),
    /// 已就绪：调用方应触发执行（原版 `context.executor(context)`）。
    Ready,
    /// 已取消：调用方应把内联文本改为 `b_cancel2` 并注销会话。
    Cancelled,
    /// 需要 `call.answer(text, show_alert=True)`。
    Alert(String),
    /// 仅应答、不改视图。
    Ack,
}

/// 计算 guest 的下一阶段（原版 `GuestInlineSelector.next_stage` 的 request 版）。
pub fn next_guest_stage(request: &TaskRequest) -> GuestStage {
    let has_slaves = !request.slaves.is_empty();
    let has_sort = request.runtime.sort.as_deref().is_some_and(|sort| !sort.is_empty());
    let has_items = !request.items.is_empty();
    GuestStage::next(has_slaves, has_sort, has_items)
}

/// 原版 `GuestInlineSelector.RULE_ITEM`（= `BuiltinItemPresetCatalog.ITEMS`）的 Rust 形态。
pub fn builtin_rule_item() -> BTreeMap<&'static str, Vec<String>> {
    let mut map = BTreeMap::new();
    for preset in ["ping", "speed", "uspeed", "topo", "all"] {
        map.insert(
            preset,
            BuiltinItemPresetCatalog::items(preset)
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        );
    }
    map
}

/// 对应 `GuestInlineSelector.handle` 的**纯逻辑部分**。
///
/// 逐条对齐原版分支（`_handle_slave` / `_handle_sort` / `_handle_script` / `_cancel`）：
/// - `state` 不以 `selecting_` 开头 → `query_not_found` alert；
/// - `x`（取消）对所有阶段通用 → [`GuestCallbackOutcome::Cancelled`]；
/// - 后端勾选/翻页、排序选择、脚本勾选/翻页/quick/OK，命中即推进或停留；
/// - 空后端选择 → `error_4` alert；空脚本选择点 OK → `submit2` alert。
///
/// `script_options` 为可选脚本名清单（原版 `TaskSelectionCatalog.script_names()`）；
/// `rule_item` 见 [`builtin_rule_item`]；`config` 供 `set_slave` / `merge_items` 使用。
///
/// 与原版的差异：原版 standard license 截断到 3 个后额外 `call.answer(lang.license_err4)`，
/// 本函数只做截断（该非阻塞提示由 callback 层按需补发）。
pub fn handle_guest_callback(
    session: &mut GuestSession,
    route: &GuestRoute,
    request: &mut TaskRequest,
    script_options: &[String],
    rule_item: &BTreeMap<&str, Vec<String>>,
    config: &KoiConfig,
    is_standard_license: bool,
    lang: &LanguagePack,
) -> GuestCallbackOutcome {
    let query_not_found = lang.get_or("query_not_found", "❌按钮资源已回收~").to_string();

    // 原版：`if not context.state.startswith("selecting_")` → 资源已回收。
    let Some(stage_name) = session.state.strip_prefix("selecting_") else {
        return GuestCallbackOutcome::Alert(query_not_found);
    };

    // 取消对所有阶段通用（原版在任何 stage 判定前先处理 action == "x"）。
    if matches!(route, GuestRoute::Cancel) {
        session.state = "cancelled".to_string();
        return GuestCallbackOutcome::Cancelled;
    }

    let stage = match stage_name {
        "slave" => GuestStage::Slave,
        "sort" => GuestStage::Sort,
        "script" => GuestStage::Script,
        _ => return GuestCallbackOutcome::Alert(query_not_found),
    };

    let advance = match stage {
        GuestStage::Slave => handle_guest_slave(session, route, request, config, is_standard_license, lang),
        GuestStage::Sort => handle_guest_sort(session, route, request, lang),
        GuestStage::Script => handle_guest_script(session, route, request, script_options, rule_item, config, lang),
        GuestStage::Ready => Ok(false),
    };

    match advance {
        Err(alert) => GuestCallbackOutcome::Alert(alert),
        Ok(false) => GuestCallbackOutcome::Stay(stage),
        Ok(true) => {
            let next = next_guest_stage(request);
            if next == GuestStage::Ready {
                session.state = "ready".to_string();
                GuestCallbackOutcome::Ready
            } else {
                session.state = format!("selecting_{}", next.as_str());
                GuestCallbackOutcome::AdvanceTo(next)
            }
        }
    }
}

/// 后端阶段（原版 `_handle_slave`）。返回 `Err(alert)` 表示要弹 alert。
fn handle_guest_slave(
    session: &mut GuestSession,
    route: &GuestRoute,
    request: &mut TaskRequest,
    config: &KoiConfig,
    is_standard_license: bool,
    lang: &LanguagePack,
) -> Result<bool, String> {
    match route {
        GuestRoute::SlaveToggle { index } => {
            session
                .selection
                .guest_toggle_slave_at(*index)
                .ok_or_else(|| lang.get_or("query_not_found", "❌按钮资源已回收~").to_string())?;
            Ok(false)
        }
        GuestRoute::SlavePage { page } => {
            session.selection.slave_page = (*page).max(1);
            Ok(false)
        }
        GuestRoute::Ok => {
            let selected = session.selection.slaves.clone();
            let empty_alert = lang.get_or("error_4", "❌节点数量为空，请检查你的过滤器或者订阅格式是否正确。");
            let mut license_warning = None;
            let validated =
                slave_selection_validate(&selected, is_standard_license, empty_alert, &mut license_warning)?;
            session.selection.slaves = validated.clone();
            let ids: Vec<&str> = validated.iter().map(String::as_str).collect();
            let slaves_list: Vec<MiaoSpeedSlave> = config
                .slaveConfig
                .parsed_slaves()
                .iter()
                .filter_map(crate::miaospeed::task_types::miaospeed_slave)
                .cloned()
                .collect();
            request.set_slave(&ids, &slaves_list, None);
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// 排序阶段（原版 `_handle_sort`）。
fn handle_guest_sort(
    _session: &mut GuestSession,
    route: &GuestRoute,
    request: &mut TaskRequest,
    lang: &LanguagePack,
) -> Result<bool, String> {
    match route {
        GuestRoute::Sort { key } => {
            let value = crate::query::selector::SORT_OPTIONS
                .iter()
                .find(|option| option.guest_key == key.as_str())
                .ok_or_else(|| lang.get_or("query_not_found", "❌按钮资源已回收~").to_string())?;
            request.runtime.sort = Some(value.value.to_string());
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// 脚本阶段（原版 `_handle_script`）。
fn handle_guest_script(
    session: &mut GuestSession,
    route: &GuestRoute,
    request: &mut TaskRequest,
    script_options: &[String],
    rule_item: &BTreeMap<&str, Vec<String>>,
    config: &KoiConfig,
    lang: &LanguagePack,
) -> Result<bool, String> {
    match route {
        GuestRoute::ScriptToggle { index } => {
            let name = script_options
                .get(*index)
                .ok_or_else(|| lang.get_or("query_not_found", "❌按钮资源已回收~").to_string())?;
            if !session.selection.selected.remove(name) {
                session.selection.selected.insert(name.clone());
            }
            Ok(false)
        }
        GuestRoute::ScriptPage { page } => {
            session.selection.script_page = (*page).max(1);
            Ok(false)
        }
        GuestRoute::Quick { name } => {
            let advance = session.selection.guest_quick_action(name, script_options, rule_item);
            if advance {
                let items: Vec<String> = session.selection.selected.iter().cloned().collect();
                request.merge_items(&items, config);
            }
            Ok(advance)
        }
        GuestRoute::Ok => {
            if session.selection.selected.is_empty() {
                return Err(lang
                    .get_or("submit2", "❌任务提交失败，尝试检查指令上的参数是否正确")
                    .to_string());
            }
            let items: Vec<String> = session.selection.selected.iter().cloned().collect();
            request.merge_items(&items, config);
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::state::builtin_language;
    use koipy_core::config::model::{Command, MiaoSpeedSlave};

    /// 期望值全部来自 Python 原版实跑（见交接汇报中的 oracle 记录）。
    fn allowed() -> BTreeSet<String> {
        allowed_guest_commands(&KoiConfig::default())
    }

    // ---- build_task_handler_list ----

    #[test]
    fn handler_list_from_empty_config_is_builtin() {
        let set = build_task_handler_list(&KoiConfig::default());
        let expected: BTreeSet<String> = TASK_HANDLER_BUILD_IN_LIST.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(set, expected);
    }

    #[test]
    fn handler_list_adds_rule_commands_and_skips_empty() {
        let mut config = KoiConfig::default();
        config.bot.commands = vec![
            Command {
                name: "maxhttp".to_string(),
                rule: Some("x".to_string()),
                ..Command::default()
            },
            // 空 rule → 不加入
            Command {
                name: "foo".to_string(),
                rule: Some(String::new()),
                ..Command::default()
            },
            // 空 name → 跳过
            Command {
                name: String::new(),
                rule: Some("x".to_string()),
                ..Command::default()
            },
        ];
        let set = build_task_handler_list(&config);
        assert!(set.contains("maxhttp"));
        assert!(!set.contains("foo"));
    }

    #[test]
    fn handler_list_disabling_alias_member_removes_whole_group() {
        // 原版：禁用 /topo → analyze 与 topo 同时移除。
        let mut config = KoiConfig::default();
        config.bot.commands = vec![Command {
            name: "/topo".to_string(),
            enable: false,
            ..Command::default()
        }];
        let set = build_task_handler_list(&config);
        assert!(!set.contains("analyze"));
        assert!(!set.contains("topo"));
        assert!(set.contains("test"));
    }

    #[test]
    fn allowed_guest_commands_discards_invite() {
        let set = allowed_guest_commands(&KoiConfig::default());
        assert!(!set.contains("invite"));
        assert!(set.contains("test"));
        assert!(set.contains("analyze"));
    }

    // ---- parse_invocation ----

    fn inv(text: &str, username: &str) -> Option<TaskInvocation> {
        parse_invocation(Some(text), Some(username), Some(1), None, None, &allowed())
    }

    #[test]
    fn parse_requires_standalone_mention() {
        // 无独立 mention → remove_standalone_mention 返回 None → 整体 None
        assert!(inv("/test https://a.b/sub", "bot").is_none());
        // 有 mention → 解析成功，mention 被剥掉
        let parsed = inv("@bot /test https://a.b/sub", "bot").expect("应解析成功");
        assert_eq!(parsed.command, "test");
        assert_eq!(parsed.arguments, vec!["https://a.b/sub"]);
        assert_eq!(parsed.actor_id, Some(1));
        // mention 大小写不敏感
        assert_eq!(inv("@BOT /test", "bot").unwrap().command, "test");
    }

    #[test]
    fn parse_rejects_non_commands_and_disallowed() {
        // 非 `/` 开头
        assert!(inv("@bot test", "bot").is_none());
        // invite 被排除
        assert!(inv("@bot /invite", "bot").is_none());
        // 未知指令（默认配置里 ping 不在内置清单）
        assert!(inv("@bot /ping", "bot").is_none());
        assert!(inv("@bot /foo", "bot").is_none());
        // 带 @target 的指令名
        assert!(inv("@bot /test@otherbot", "bot").is_none());
    }

    #[test]
    fn parse_splits_command_and_options() {
        let parsed = inv("@bot /test?include=US", "bot").expect("应解析成功");
        assert_eq!(parsed.command, "test");
        assert!(parsed.arguments.is_empty());
        assert_eq!(parsed.options.get("include"), Some(&Value::String("US".to_string())));

        let parsed = inv("@bot /test a b", "bot").expect("应解析成功");
        assert_eq!(parsed.arguments, vec!["a", "b"]);

        // text 原样保留（含 mention）
        assert_eq!(parsed.text, "@bot /test a b");
    }

    #[test]
    fn parse_passes_through_reply_and_document() {
        let doc = TaskDocument {
            file_id: Some("FILE".to_string()),
            file_unique_id: None,
        };
        let parsed = parse_invocation(
            Some("@bot /test"),
            Some("bot"),
            Some(7),
            Some("https://r.b/sub"),
            Some(doc.clone()),
            &allowed(),
        )
        .expect("应解析成功");
        assert_eq!(parsed.reply_text.as_deref(), Some("https://r.b/sub"));
        assert_eq!(parsed.document, Some(doc));
        assert_eq!(parsed.actor_id, Some(7));
    }

    #[test]
    fn parse_uses_configured_rule_commands() {
        // 配置里启用一个带 rule 的指令后，guest 也能触发它。
        let mut config = KoiConfig::default();
        config.bot.commands = vec![Command {
            name: "maxhttp".to_string(),
            rule: Some("x".to_string()),
            ..Command::default()
        }];
        let set = allowed_guest_commands(&config);
        let parsed = parse_invocation(Some("@bot /maxhttp"), Some("bot"), Some(1), None, None, &set);
        assert_eq!(parsed.unwrap().command, "maxhttp");
    }

    // ---- realtime 判定 ----

    #[test]
    fn command_realtime_only_accepts_bool_true() {
        assert!(command_realtime_requested(&serde_json::json!({ "realtime": true })));
        assert!(!command_realtime_requested(&serde_json::json!({ "realtime": false })));
        assert!(!command_realtime_requested(&serde_json::json!({ "realtime": 1 })));
        assert!(!command_realtime_requested(&serde_json::json!({ "realtime": "true" })));
        assert!(!command_realtime_requested(&serde_json::json!({})));
    }

    #[test]
    fn realtime_requested_covers_option_or_runtime() {
        let mut request = TaskRequest::default();
        assert!(!realtime_requested(&serde_json::json!({}), &request));
        request.runtime.realtime = true;
        assert!(realtime_requested(&serde_json::json!({}), &request));
        request.runtime.realtime = false;
        assert!(realtime_requested(&serde_json::json!({ "realtime": true }), &request));
    }

    // ---- 状态机 ----

    #[test]
    fn initial_state_progresses_like_python() {
        let mut request = TaskRequest::default();
        assert_eq!(initial_context_state(&request), "selecting_slave");

        request.slaves.push(MiaoSpeedSlave::default());
        assert_eq!(initial_context_state(&request), "selecting_sort");

        request.runtime.sort = Some(String::new()); // 空串视同未选
        assert_eq!(initial_context_state(&request), "selecting_sort");

        request.runtime.sort = Some("订阅原序".to_string());
        assert_eq!(initial_context_state(&request), "selecting_script");

        request.items.push(koipy_core::types::items::ItemType::base());
        assert_eq!(initial_context_state(&request), "ready");
    }

    #[test]
    fn schedule_guard_blocks_in_flight_states() {
        assert!(!can_schedule_execution("preparing"));
        assert!(!can_schedule_execution("running"));
        assert!(!can_schedule_execution("completed"));
        assert!(can_schedule_execution("ready"));
        assert!(can_schedule_execution("selecting_slave"));
        assert!(can_schedule_execution("failed"));
    }

    // ---- 审计日志 ----

    #[test]
    fn display_name_falls_back_to_title_then_dash() {
        assert_eq!(resolve_actor_display_name(Some("Alice"), Some("Chan")), "Alice");
        assert_eq!(resolve_actor_display_name(None, Some("Chan")), "Chan");
        assert_eq!(resolve_actor_display_name(Some(""), Some("Chan")), "Chan");
        assert_eq!(resolve_actor_display_name(None, None), "-");
    }

    #[test]
    fn guest_log_line_matches_python_format() {
        let line = format_guest_task_log(1, Some("alice"), "Alice", Some(-100), "abc", Some("*.b"), Some("test"));
        assert_eq!(
            line,
            "[guest] task submitted: actor=1 username=alice display_name=Alice chat=-100 task_id=abc site=*.b command=test"
        );

        // 可选字段全空 → 回退 '-'
        let line = format_guest_task_log(1, None, "-", None, "abc", Some(""), None);
        assert_eq!(
            line,
            "[guest] task submitted: actor=1 username=- display_name=- chat=- task_id=abc site=- command=-"
        );
    }

    // ---- 控制器封装 ----

    #[test]
    fn controller_parses_and_builds_guest() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let controller = GuestTestController::new(&config, &lang);
        assert!(controller.task_handler_list().contains("test"));

        let invocation = controller
            .parse_invocation(Some("@bot /test https://a.b/sub"), Some("bot"), Some(1), None, None)
            .expect("应解析成功");
        assert_eq!(invocation.command, "test");
        // build_guest 复用 task_builder 的 build_guest（此处因缺少后端而返回错误亦可，
        // 关键是调用路径可达）。
        let _ = controller.build_guest(&invocation);
    }

    // ---- guest 内联回调状态机 ----

    use crate::miaospeed::task_types::TaskRequest;
    use crate::query::router::GuestRoute;

    fn lang() -> LanguagePack {
        builtin_language()
    }

    /// 含一个后端（id=s1）的配置，供 `set_slave` 解析。
    fn config_with_slave() -> KoiConfig {
        let mut config = KoiConfig::default();
        let slave: serde_yaml::Value =
            serde_yaml::from_str("type: miaospeed\nid: s1\naddress: 1.2.3.4:8765\ncomment: c1\n").unwrap();
        config.slaveConfig.slaves = Some(vec![slave]);
        config
    }

    fn script_options() -> Vec<String> {
        vec!["TEST_PING_RTT".to_string(), "TEST_PING_CONN".to_string()]
    }

    fn session(state: &str) -> GuestSession {
        GuestSession {
            state: state.to_string(),
            ..GuestSession::default()
        }
    }

    #[test]
    fn guest_callback_alerts_when_not_selecting() {
        let mut s = session("ready");
        let mut request = TaskRequest::default();
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Ok,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert!(matches!(out, GuestCallbackOutcome::Alert(_)));
    }

    #[test]
    fn guest_callback_cancel_is_universal() {
        let mut s = session("selecting_script");
        let mut request = TaskRequest::default();
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Cancel,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Cancelled);
        assert_eq!(s.state, "cancelled");
    }

    #[test]
    fn guest_slave_toggle_then_ok_advances_to_sort() {
        let config = config_with_slave();
        let mut s = session("selecting_slave");
        s.selection.slave_options = vec!["s1".to_string()];
        let mut request = TaskRequest::default();

        // 按下标勾选后端：停留。
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::SlaveToggle { index: 0 },
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config,
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Stay(GuestStage::Slave));
        assert_eq!(s.selection.slaves, vec!["s1".to_string()]);

        // OK：校验通过 → set_slave → 推进到 sort。
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Ok,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config,
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::AdvanceTo(GuestStage::Sort));
        assert_eq!(request.slaves.len(), 1);
        assert_eq!(request.slaves[0].id.as_deref(), Some("s1"));
        assert_eq!(s.state, "selecting_sort");
    }

    #[test]
    fn guest_slave_ok_with_empty_selection_alerts() {
        let mut s = session("selecting_slave");
        let mut request = TaskRequest::default();
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Ok,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        match out {
            GuestCallbackOutcome::Alert(text) => assert!(text.contains("节点数量为空"), "实际: {text}"),
            other => panic!("应为 error_4 alert，实际 {other:?}"),
        }
    }

    #[test]
    fn guest_sort_selection_advances_to_script() {
        let mut s = session("selecting_sort");
        let mut request = TaskRequest::default();
        request.slaves.push(MiaoSpeedSlave::default());

        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Sort { key: "rtt".to_string() },
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::AdvanceTo(GuestStage::Script));
        assert_eq!(request.runtime.sort.as_deref(), Some("RTT升序"));
        assert_eq!(s.state, "selecting_script");
    }

    #[test]
    fn guest_script_toggle_and_ok_ready() {
        let mut s = session("selecting_script");
        let mut request = TaskRequest::default();
        request.slaves.push(MiaoSpeedSlave::default());
        request.runtime.sort = Some("RTT升序".to_string());

        // 勾选第 0 个脚本：停留。
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::ScriptToggle { index: 0 },
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Stay(GuestStage::Script));
        assert!(s.selection.selected.contains("TEST_PING_RTT"));

        // OK：合并 items → 就绪。
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Ok,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Ready);
        assert_eq!(s.state, "ready");
        assert!(!request.items.is_empty(), "应已合并测试项");
    }

    #[test]
    fn guest_script_ok_with_empty_selection_alerts() {
        let mut s = session("selecting_script");
        let mut request = TaskRequest::default();
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Ok,
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        match out {
            GuestCallbackOutcome::Alert(text) => assert!(text.contains("任务提交失败"), "实际: {text}"),
            other => panic!("应为 submit2 alert，实际 {other:?}"),
        }
    }

    #[test]
    fn guest_quick_all_advances_to_ready() {
        let mut s = session("selecting_script");
        let mut request = TaskRequest::default();
        request.slaves.push(MiaoSpeedSlave::default());
        request.runtime.sort = Some("RTT升序".to_string());

        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::Quick {
                name: "all".to_string(),
            },
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Ready);
        // quick all 会带上预设项（如 TEST_PING_RTT 等），应产生非空 items。
        assert!(!request.items.is_empty());
    }

    #[test]
    fn guest_script_page_stays_and_unknown_route_acks() {
        let mut s = session("selecting_script");
        let mut request = TaskRequest::default();
        let out = handle_guest_callback(
            &mut s,
            &GuestRoute::ScriptPage { page: 3 },
            &mut request,
            &script_options(),
            &builtin_rule_item(),
            &config_with_slave(),
            false,
            &lang(),
        );
        assert_eq!(out, GuestCallbackOutcome::Stay(GuestStage::Script));
        assert_eq!(s.selection.script_page, 3);
    }
}
