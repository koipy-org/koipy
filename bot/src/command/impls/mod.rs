//! TG-03 指令集（对应 Python `bot/impl/command/*`）。
//!
//! 组织方式与原版的对应关系：
//! - [`info`]   ← `info.py` / `about.py` / `license.py` / `logs.py` / `demo.py`
//! - [`power`]  ← `power.py` / `nightshift.py` / `leave.py` / `reload.py`
//! - [`grant`]  ← `grant.py`
//! - [`langcmd`]← `lang.py`
//! - [`crud`]   ← `curd.py` 的消息指令部分（callback 部分属 TG-04）
//! - [`rule`]   ← `rule.py` 的消息指令部分
//! - [`sub`]    ← `subinfo.py` / `checkslaves.py`
//! - [`task`]   ← `test.py` / `repeat.py` / `invite.py` 的框架部分
//! - [`schemes`]← `bot/impl/schemes/*`（`miaospeed://` 深链的纯计算部分）
//! - [`born`]   ← `born.py`（首条私聊消息成为管理员的判定逻辑）
//!
//! 依赖缺口（本轮做「框架 + 明确的未接入应答」）：
//! - 订阅拉取（SUB-01）、miaospeed 后端（MS-01~04）、队列与定时器（TG-05）、
//!   按钮/callback（TG-04）、license 校验（SEC-02）。
//!
//! 注意：`schemes` / `born` 都不是 `/指令`，而是按消息前缀 / 私聊首条消息触发，
//! 因此**不注册进 [`Registry`]**；它们的纯逻辑在此暴露，接线留待 telegram 层。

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

use std::time::Instant;

use serde_yaml::Value;

use crate::command::{Access, Registry};

/// 任务类指令清单（原版 `TASK_HANDLER_BUILD_IN_LIST`），
/// 对应 loader 里 `command(TASK_HANDLER_LIST, ...) & license_filter(...) & KoipyFilter.user()`。
pub const TASK_HANDLERS: &[&str] = &["test", "analyze", "topo", "speed", "invite", "uspeed"];

/// 把 TG-03 全部指令注册进注册表（权限逐条对照原版 loader）。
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

    // 任务类：User + license gate（原版 license_filter）
    for name in TASK_HANDLERS {
        registry.register(name, task::task_stub, Access::user().licensed());
    }
}

// ---------------------------------------------------------------------------
// 共享助手
// ---------------------------------------------------------------------------

/// 取一条文案，缺失时返回空串（对应原版 dataclass 字段默认值 `''`）。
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

/// `ArgCleaner.getarg`：`text.strip().split(sep)` 后丢弃空段。
pub(crate) fn getargs(text: &str, sep: char) -> Vec<String> {
    text.trim()
        .split(sep)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// 当前消息命中的指令名（不含 `/` 与 `@target`）。
///
/// 原版 handler 靠 `message.text.startswith("/leave")` 区分别名，
/// 这里从消息文本还原等价信息。
pub(crate) fn invoked_name(ctx: &crate::command::MessageContext) -> &str {
    let rest = ctx.text.trim_start().strip_prefix('/').unwrap_or("");
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let head = &rest[..end];
    match head.split_once('@') {
        Some((name, _)) => name,
        None => head,
    }
}

/// 把配置里的 ID/字符串值解析成 i64（对应原版把 user 列表当 int 集合用）。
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

/// `json.dumps(value, indent=4, ensure_ascii=False)` 的等价实现。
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

/// 把执行耗时格式化成原版的样子：`<1ms` 或 `x.xxms`。
pub(crate) fn format_time_cost(started: &Instant) -> String {
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    if ms < 1.0 {
        "<1ms".to_string()
    } else {
        format!("{ms:.2}ms")
    }
}

/// 把长文本截断到 Telegram 单条消息的安全长度以内。
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let cut: String = text.chars().take(max_chars).collect();
    format!("{cut}\n…（内容过长已截断）")
}
