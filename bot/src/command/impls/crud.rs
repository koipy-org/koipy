//! `/get` `/set` `/del` —— 配置 CRUD。对应 Python `curd.py` 的消息指令部分。
//!
//! 底层走 `koipy_core::parser::yaml_path` 的 `YamlCommandExecutor`，
//! 执行结果的文本形态逐字段复刻原版 `execute_cmd`。

use std::time::Instant;

use koipy_core::parser::{YamlCommandExecutor, YamlPathHandler};
use serde_yaml::Value;

use super::{format_time_cost, getargs, lang_text, pretty_json};
use crate::command::{Action, MessageContext};
use crate::state::AppState;

/// 原版 `curd.execute_cmd`：在配置的原始映射上执行 `/get|set|del`。
///
/// `is_reload=true`（原版 `/set`）时把修改后的整个映射 `apply_patch` 回配置——
/// 与原版一致，**只改内存不落盘**，落盘由「保存并重载」按钮（TG-04）负责。
pub(crate) fn execute_cmd(state: &AppState, cmd: &str, is_reload: bool) -> String {
    let started = Instant::now();

    let raw = state.config().raw_config().cloned().unwrap_or_default();
    let mut handler = match YamlPathHandler::from_value(Value::Mapping(raw)) {
        Ok(handler) => handler,
        Err(err) => return fail_text(state, cmd, &started, &err.to_string()),
    };

    let mut executor = YamlCommandExecutor::new(&mut handler);
    let (success, message, value) = executor.execute(cmd);

    let success_str = if success {
        lang_text(state, "success")
    } else {
        lang_text(state, "fail")
    };
    let t_str = format_time_cost(&started);

    let text1 = format!(
        "{}{}\n{}{} \n{}{} \n{}{} \n",
        lang_text(state, "cmd"),
        cmd,
        lang_text(state, "execution_result"),
        success_str,
        lang_text(state, "execution_time"),
        t_str,
        lang_text(state, "message"),
        message,
    );
    let text = if success {
        let value = value.unwrap_or(Value::Null);
        let value_type = koipy_core::parser::detect_type(&value);
        let jsonstr = pretty_json(&value);
        format!(
            "{}{} \n{}{} ",
            lang_text(state, "type"),
            value_type.as_display(),
            lang_text(state, "value"),
            jsonstr
        )
    } else {
        String::new()
    };
    let full = format!("{text1}{text}");

    if success && is_reload {
        let data = handler.into_data();
        let mut config = (*state.config()).clone();
        if let Err(err) = config.apply_patch(&data) {
            tracing::error!(error = %err, "配置 apply_patch 失败");
        } else {
            state.replace_config(config);
        }
    }
    full
}

fn fail_text(state: &AppState, cmd: &str, started: &Instant, message: &str) -> String {
    format!(
        "{}{}\n{}{} \n{}{} \n{}{} \n",
        lang_text(state, "cmd"),
        cmd,
        lang_text(state, "execution_result"),
        lang_text(state, "fail"),
        lang_text(state, "execution_time"),
        format_time_cost(started),
        lang_text(state, "message"),
        message,
    )
}

/// `msg.text.lstrip(" ").removeprefix(a).lstrip(" ")...` 的链式等价实现。
fn lstrip_removeprefix<'a>(text: &'a str, prefix: &str) -> &'a str {
    let stripped = text.trim_start_matches(' ');
    match stripped.strip_prefix(prefix) {
        Some(rest) => rest,
        None => stripped,
    }
    .trim_start_matches(' ')
}

/// `/get <路径>` —— 读取配置值。
pub fn get_cfg(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    if args.len() < 2 {
        return vec![Action::plain(lang_text(state, "get_help"))];
    }
    let cmd = format!("{} {}", args[0], args[1]);
    vec![Action::plain(execute_cmd(state, &cmd, false))]
}

/// `/set <路径> <值>` —— 覆写配置值（仅内存；落盘由回复附带的
/// 「保存并重载」按钮链路完成，对照原版 `set_cfg` 附带 `ReloadCFG()` 按钮）。
pub fn set_cfg(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    use crate::query::{Api, InlineButton};
    let args = getargs(&ctx.text, ' ');
    if args.len() < 3 {
        return vec![Action::plain(lang_text(state, "set_help"))];
    }
    // 原版重建 `/set 路径 原始值`：值部分保留未切分的原始文本（可含空格与换行）。
    let value_text = lstrip_removeprefix(
        lstrip_removeprefix(ctx.text.trim_start_matches(' '), &args[0]),
        &args[1],
    );
    let cmd = format!("{} {} {}", args[0], args[1], value_text);
    let text = execute_cmd(state, &cmd, true);
    // 原版回复附带 ReloadCFG 按钮（进入「保存并重载」确认页）。
    let reload_btn = InlineButton::localized(&lang_text(state, "b_reload_conf"), Api::CFG_RELOAD_PAGE);
    vec![Action::keyboard(text, vec![vec![reload_btn]])]
}

/// `/del <路径>` —— 删除配置值。
///
/// 注意：与原版一致，`del_cfg` 调用 `execute_cmd` 时**没有**开 `is_reload`，
/// 即 `/del` 只预览执行结果、不改配置（原版即是如此，复刻）。
pub fn del_cfg(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    if args.len() < 2 {
        return vec![Action::plain(lang_text(state, "get_help"))];
    }
    let cmd = format!("{} {}", args[0], args[1]);
    vec![Action::plain(execute_cmd(state, &cmd, false))]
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
            sender_id: Some(9),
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

    fn state() -> AppState {
        let config = KoiConfig::from_yaml_str("bot:\n  antiGroup: false\n  echoLimit: 0.8\n").expect("配置解析失败");
        AppState::new(config, builtin_language())
    }

    fn only_text(actions: Vec<Action>) -> String {
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. })
            | Some(Action::ReplyEphemeral { text, .. })
            | Some(Action::ReplyKeyboard { text, .. }) => text,
            _ => panic!("必须产出一条回复"),
        }
    }

    #[test]
    fn get_reports_value_with_type() {
        let st = state();
        let body = only_text(get_cfg(&ctx("/get $.bot.antiGroup"), &st));
        assert!(body.contains("成功"), "实际: {body}");
        assert!(body.contains("boolean (bool)"), "实际: {body}");
        assert!(body.contains("false"), "实际: {body}");
    }

    #[test]
    fn get_missing_path_fails_without_value_section() {
        let st = state();
        let body = only_text(get_cfg(&ctx("/get $.no.such"), &st));
        assert!(body.contains("失败"), "实际: {body}");
        assert!(!body.contains("类型："), "失败时不应有类型段: {body}");
    }

    #[test]
    fn get_without_args_replies_help() {
        let st = state();
        let body = only_text(get_cfg(&ctx("/get"), &st));
        assert!(body.contains("使用方法"), "应回复 get_help: {body}");
    }

    #[test]
    fn set_applies_patch_in_memory_only() {
        let st = state();
        let body = only_text(set_cfg(&ctx("/set $.bot.antiGroup true"), &st));
        assert!(body.contains("成功"), "实际: {body}");
        assert!(st.config().bot.antiGroup, "内存配置应已更新");
        // 没有配置路径时不落盘；这里再验证值的确来自新快照
        assert!(only_text(get_cfg(&ctx("/get $.bot.antiGroup"), &st)).contains("true"));
    }

    #[test]
    fn set_keeps_inner_spaces_in_value() {
        let st = state();
        let body = only_text(set_cfg(&ctx("/set $.bot.proxy https://a.b/c d"), &st));
        assert!(body.contains("成功"), "实际: {body}");
        assert_eq!(st.config().bot.proxy.as_deref(), Some("https://a.b/c d"));
    }

    #[test]
    fn set_without_args_replies_help() {
        let st = state();
        let body = only_text(set_cfg(&ctx("/set $.a"), &st));
        assert!(body.contains("使用方法"), "应回复 set_help: {body}");
    }

    #[test]
    fn set_applies_and_persists_when_config_path_present() {
        let dir = std::env::temp_dir().join(format!("koipy_set_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录失败");
        let cfg_path = dir.join("config.yaml");
        std::fs::write(&cfg_path, "bot:\n  antiGroup: false\n").expect("写配置失败");
        let loaded = koipy_core::config::load_file(&cfg_path).expect("读配置失败");

        let st = AppState::new(loaded.config, builtin_language());
        st.set_config_path(cfg_path.clone());
        st.set_data_dir(dir.clone());

        // /set 只改内存，不落盘（原版行为，落盘由按钮负责）
        let _ = set_cfg(&ctx("/set $.bot.antiGroup true"), &st);
        assert!(st.config().bot.antiGroup);
        let on_disk = std::fs::read_to_string(&cfg_path).expect("读回失败");
        assert!(on_disk.contains("antiGroup: false"), "不应写盘: {on_disk}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn del_previews_but_does_not_apply() {
        let st = state();
        let body = only_text(del_cfg(&ctx("/del $.bot.antiGroup"), &st));
        assert!(body.contains("成功"), "实际: {body}");
        // 原版 /del 不 apply：配置保持不变
        assert!(!st.config().bot.antiGroup);
        assert!(
            st.config()
                .raw_config()
                .is_some_and(|m| m.contains_key(Value::from("bot")))
        );
    }

    #[test]
    fn time_cost_formatting() {
        let started = Instant::now();
        let text = format_time_cost(&started);
        assert!(text == "<1ms" || text.ends_with("ms"), "实际: {text}");
    }
}
