//! Registers command handlers and provides shared formatting helpers.

pub mod born;
pub mod crud;
pub mod grant;
pub mod guest;
pub mod info;
pub mod langcmd;
pub mod power;
pub mod rule;
pub mod schemes;
pub mod sub;
pub mod task;

use std::collections::BTreeSet;
use std::time::Instant;

use serde_yaml::Value;

use crate::command::{Access, Registry};

/// Built-in task command names.
pub const TASK_HANDLERS: &[&str] = &["test", "analyze", "topo", "speed", "invite", "uspeed"];

/// Command aliases that share an enabled state.
pub const TASK_HANDLER_ALIAS_GROUPS: &[&[&str]] = &[&["analyze", "topo"]];

/// Collects the available task command names.
pub fn task_handler_list(config: &koipy_core::config::KoiConfig) -> BTreeSet<String> {
    let mut handlers: BTreeSet<String> = TASK_HANDLERS.iter().map(|s| (*s).to_string()).collect();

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

/// Registers the bot's command handlers.
pub fn register_all(registry: &mut Registry) {
    // Admin
    registry.register("killme", power::killme, Access::admin());
    registry.register("kill", power::killme, Access::admin());
    registry.register("restart", power::restart, Access::admin());
    registry.register("reboot", power::restart, Access::admin());
    registry.register("system", info::system, Access::admin());
    registry.register("nightshift", power::nightshift, Access::admin());
    registry.register("setantigroup", power::leave, Access::admin());
    registry.register("leave", power::leave, Access::admin());
    registry.register("reload", power::reload, Access::admin());
    registry.register("grant", grant::grant, Access::admin());
    registry.register("ungrant", grant::grant, Access::admin());
    registry.register("log", info::log, Access::admin());
    registry.register("logs", info::log, Access::admin());
    registry.register("panel", info::panel, Access::admin());
    registry.register("get", crud::get_cfg, Access::admin());
    registry.register("set", crud::set_cfg, Access::admin());
    registry.register("del", crud::del_cfg, Access::admin());
    registry.register("lang", langcmd::lang, Access::admin());

    // User
    registry.register("re", task::repeat_task, Access::user());
    registry.register("license", info::license, Access::user());
    registry.register("checkslave", sub::checkslaves, Access::user());
    registry.register("checkslaves", sub::checkslaves, Access::user());
    registry.register("rule", rule::rule_new, Access::user());
    registry.register("new", rule::rule_new, Access::user());
    registry.register("remove", rule::rule_remove, Access::user());
    registry.register("demo", info::demo, Access::user());

    // Tourist
    registry.register("subinfo", sub::subinfo, Access::tourist());
    registry.register("traffic", sub::subinfo, Access::tourist());
    registry.register("流量查询", sub::subinfo, Access::tourist());
    registry.register("about", info::about, Access::tourist());

    // Task commands are resolved from configuration during dispatch.
}

// ---------------------------------------------------------------------------
// 共享助手
// ---------------------------------------------------------------------------

/// Looks up a localized message with a fallback.
pub(crate) fn lang_text(state: &crate::state::AppState, key: &str) -> String {
    state.language().get(key).map(str::to_string).unwrap_or_default()
}

/// 取一条文案，缺失时用兜底值。
pub(crate) fn lang_text_or(state: &crate::state::AppState, key: &str, fallback: &str) -> String {
    state
        .language()
        .get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// Splits trimmed command text and skips empty arguments.
pub(crate) fn getargs(text: &str, sep: char) -> Vec<String> {
    text.trim()
        .split(sep)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Extracts the command name used by the sender.
pub(crate) fn invoked_name(ctx: &crate::command::MessageContext) -> &str {
    let rest = ctx.text.trim_start().strip_prefix('/').unwrap_or("");
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let head = &rest[..end];
    match head.split_once('@') {
        Some((name, _)) => name,
        None => head,
    }
}

/// Converts a configuration value to a signed integer when possible.
pub(crate) fn value_as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// `utils.cleaner.parse_url`（不带 subconverter 配置）：提取第一个 http(s) 订阅地址。
pub(crate) fn parse_url_simple(string: &str) -> Option<String> {
    koipy_core::cleaner::parse_url(string, None)
}

/// Formats JSON with four-space indentation and readable Unicode.
pub(crate) fn pretty_json(value: &Value) -> String {
    let json_value = match serde_json::to_value(value) {
        Ok(v) => v,
        Err(_) => return format!("{value:?}"),
    };
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut buf = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut buf, formatter);
    if serde::Serialize::serialize(&json_value, &mut serializer).is_err() {
        return format!("{value:?}");
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Formats elapsed time in milliseconds with a submillisecond label.
pub(crate) fn format_time_cost(started: &Instant) -> String {
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    if ms < 1.0 {
        "<1ms".to_string()
    } else {
        format!("{ms:.2}ms")
    }
}
