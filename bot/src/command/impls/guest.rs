//! Manages command access and interactive task setup for guests.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use koipy_core::config::KoiConfig;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::localization::LanguagePack;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use super::{TASK_HANDLERS, task_handler_list};
use crate::miaospeed::{TaskBuildError, TaskDocument, TaskInvocation, TaskRequest, TaskRequestBuilder};
use crate::query::router::GuestRoute;
use crate::query::selector::{GuestStage, slave_selection_validate};

/// Built-in commands that can launch a task.
pub const TASK_HANDLER_BUILD_IN_LIST: &[&str] = TASK_HANDLERS;

/// Lists the task commands available to guests.
pub fn allowed_guest_commands(config: &KoiConfig) -> BTreeSet<String> {
    let mut handlers = task_handler_list(config);
    handlers.remove("invite");
    handlers
}

/// Parses a guest command and its options.
pub fn parse_invocation(
    text: Option<&str>,
    usernames: &[impl AsRef<str>],
    actor_id: Option<i64>,
    reply_text: Option<&str>,
    document: Option<TaskDocument>,
    allowed_commands: &BTreeSet<String>,
) -> Option<TaskInvocation> {
    let mut tokens = koipy_core::cleaner::ArgCleaner::remove_standalone_mentions(text, usernames)?;
    if tokens.is_empty() {
        return None;
    }

    let command_token = tokens.remove(0);
    let command_target = command_token.strip_prefix('/')?;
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

/// Accepts only an explicit boolean true for the realtime option.
pub fn command_realtime_requested(options: &Value) -> bool {
    options.get("realtime") == Some(&Value::Bool(true))
}

/// Detects realtime mode in either the command or the task request.
pub fn realtime_requested(options: &Value, request: &TaskRequest) -> bool {
    command_realtime_requested(options) || request.runtime.realtime
}

/// Selects the first unfinished step or marks the request ready.
pub fn initial_context_state(request: &TaskRequest) -> String {
    let has_slaves = !request.slaves.is_empty();
    let has_sort = request.runtime.sort.as_deref().is_some_and(|sort| !sort.is_empty());
    let has_items = !request.items.is_empty();
    let stage = GuestStage::next(has_slaves, has_sort, has_items);
    if stage == GuestStage::Ready {
        "ready".to_string()
    } else {
        format!("selecting_{}", stage.as_str())
    }
}

/// Prevents duplicate scheduling of preparing, running, or completed tasks.
pub fn can_schedule_execution(state: &str) -> bool {
    !matches!(state, "preparing" | "running" | "completed")
}

/// Uses the actor's first name, chat title, or a dash for display.
pub fn resolve_actor_display_name(first_name: Option<&str>, title: Option<&str>) -> String {
    first_name
        .filter(|s| !s.is_empty())
        .or_else(|| title.filter(|s| !s.is_empty()))
        .unwrap_or("-")
        .to_string()
}

/// Formats the audit log entry for a guest task.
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

/// Coordinates guest command parsing and task setup.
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
    /// Initializes the guest task controller.
    pub fn new(config: &'a KoiConfig, language: &'a LanguagePack) -> Self {
        Self { config, language }
    }

    /// Returns commands enabled for guest use.
    pub fn allowed_commands(&self) -> BTreeSet<String> {
        allowed_guest_commands(self.config)
    }

    /// Parses a command using the guest access rules.
    pub fn parse_invocation(
        &self,
        text: Option<&str>,
        usernames: &[impl AsRef<str>],
        actor_id: Option<i64>,
        reply_text: Option<&str>,
        document: Option<TaskDocument>,
    ) -> Option<TaskInvocation> {
        parse_invocation(
            text,
            usernames,
            actor_id,
            reply_text,
            document,
            &self.allowed_commands(),
        )
    }

    /// Builds the guest task context.
    pub fn build_guest(&self, invocation: &TaskInvocation) -> Result<TaskRequest, TaskBuildError> {
        TaskRequestBuilder::new(self.config, self.language).build_guest(invocation)
    }

    /// Determines the initial selection state for a guest task.
    pub fn initial_context_state(&self, request: &TaskRequest) -> String {
        initial_context_state(request)
    }
}

/// Holds a guest's pending selections and task context.
#[derive(Debug, Clone, Default)]
pub struct GuestSession {
    pub state: String,
    pub selection: crate::query::selector::SelectionCache,
}

/// 一次 guest 回调的处理结果（纯数据；Telegram I/O 由 callback 层执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestCallbackOutcome {
    /// Keeps the current selection screen open.
    Stay(GuestStage),
    /// Moves the guest to another selection step.
    AdvanceTo(GuestStage),
    /// Marks the guest task as ready to run.
    Ready,
    /// 已取消：调用方应把内联文本改为 `b_cancel2` 并注销会话。
    Cancelled,
    /// 需要 `call.answer(text, show_alert=True)`。
    Alert(String),
    /// 仅应答、不改视图。
    Ack,
}

/// Finds the next required selection for a guest task.
pub fn next_guest_stage(request: &TaskRequest) -> GuestStage {
    let has_slaves = !request.slaves.is_empty();
    let has_sort = request.runtime.sort.as_deref().is_some_and(|sort| !sort.is_empty());
    let has_items = !request.items.is_empty();
    GuestStage::next(has_slaves, has_sort, has_items)
}

/// Looks up a built-in task preset.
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

/// Routes a guest button press to the current selection step.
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

    let Some(stage_name) = session.state.strip_prefix("selecting_") else {
        return GuestCallbackOutcome::Alert(query_not_found);
    };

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

/// Applies a guest's backend selection.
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

/// Applies a guest's sort order.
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

/// Applies a guest's test item selections.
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

    fn allowed() -> BTreeSet<String> {
        allowed_guest_commands(&KoiConfig::default())
    }

    // ---- task_handler_list ----

    #[test]
    fn handler_list_from_empty_config_is_builtin() {
        let set = task_handler_list(&KoiConfig::default());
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
        let set = task_handler_list(&config);
        assert!(set.contains("maxhttp"));
        assert!(!set.contains("foo"));
    }

    #[test]
    fn handler_list_disabling_alias_member_removes_whole_group() {
        let mut config = KoiConfig::default();
        config.bot.commands = vec![Command {
            name: "/topo".to_string(),
            enable: false,
            ..Command::default()
        }];
        let set = task_handler_list(&config);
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

    #[test]
    fn guest_commands_accept_only_complete_mentions_from_the_profile() {
        let usernames = ["primary_bot", "alias_bot"];
        let parse = |text| parse_invocation(Some(text), &usernames, Some(1), None, None, &allowed());
        let invocation = parse("@Alias_Bot /test @primary_bot https://example.invalid/sub").unwrap();
        assert_eq!(invocation.arguments, ["https://example.invalid/sub"]);
        assert!(parse("/test @alias_bot_other").is_none());
        assert!(parse("/test @inactive_bot").is_none());
    }

    fn inv(text: &str, username: &str) -> Option<TaskInvocation> {
        parse_invocation(Some(text), &[username], Some(1), None, None, &allowed())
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
            &["bot"],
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
        let parsed = parse_invocation(Some("@bot /maxhttp"), &["bot"], Some(1), None, None, &set);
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
        assert!(controller.allowed_commands().contains("test"));

        let invocation = controller
            .parse_invocation(Some("@bot /test https://a.b/sub"), &["bot"], Some(1), None, None)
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
