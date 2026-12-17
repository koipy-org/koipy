//! Handles shutdown, display settings, group access, and configuration reloads.

use super::{getargs, invoked_name, lang_text, lang_text_or};
use crate::command::{Action, Format, MessageContext};
use crate::query::{Api, InlineButton};
use crate::state::AppState;

/// Replies before asking the bot to shut down.
pub fn killme(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    vec![Action::Shutdown {
        text: Some((lang_text(state, "bye"), Format::Plain)),
        restart: false,
    }]
}

/// Requests a graceful shutdown so the supervisor can restart the bot.
pub fn restart(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    vec![Action::Shutdown {
        text: Some((lang_text(state, "reboot2"), Format::Plain)),
        restart: true,
    }]
}

/// Toggles inverted report colors for the current session.
pub fn nightshift(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let mut config = (*state.config()).clone();
    config.image.invert = !config.image.invert;
    let enabled = config.image.invert;
    state.replace_config(config);

    let text = format!(
        "{}{}",
        lang_text(state, "nightshift"),
        if enabled {
            lang_text(state, "enabled")
        } else {
            lang_text(state, "disabled")
        }
    );
    vec![Action::plain(text)]
}

/// Dispatches group departure and group invitation settings.
pub fn leave(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    if invoked_name(ctx) == "leave" {
        leave_chat(ctx, state)
    } else {
        set_anti_group(state)
    }
}

/// Requests departure from the specified group or the current chat.
fn leave_chat(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    if args.len() > 1 {
        return match args[1].parse::<i64>() {
            Ok(chat_id) => vec![Action::LeaveChat { chat_id }],
            Err(_) => vec![Action::plain(format!("{}{}", lang_text(state, "error"), args[1]))],
        };
    }
    if !ctx.chat_kind.is_group_like() {
        return vec![Action::plain(lang_text(state, "leave4"))];
    }
    vec![Action::LeaveChat { chat_id: ctx.chat_id }]
}

/// Toggles group invitation protection and saves the setting.
fn set_anti_group(state: &AppState) -> Vec<Action> {
    let mut config = (*state.config()).clone();
    config.bot.antiGroup = !config.bot.antiGroup;
    let now_on = config.bot.antiGroup;
    match state.commit_config(config) {
        Ok(()) => {
            let key = if now_on { "leave2" } else { "leave1" };
            vec![Action::plain(lang_text(state, key))]
        }
        Err(err) => {
            tracing::error!(error = %err, "防拉群开关保存失败");
            vec![Action::plain(format!("{}{err}", lang_text(state, "error")))]
        }
    }
}

/// Offers configuration reload options.
pub fn reload(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let (text, buttons) = reload_page(state);
    vec![Action::keyboard(text, buttons)]
}

pub(crate) fn reload_page(state: &AppState) -> (String, Vec<Vec<InlineButton>>) {
    let text = format!(
        "{}{}{}\n{}{}",
        lang_text(state, "reload1"),
        lang_text(state, "reload4"),
        lang_text(state, "reload2"),
        lang_text(state, "reload5"),
        lang_text(state, "reload3"),
    );
    let buttons = vec![vec![
        InlineButton::localized(
            &lang_text_or(state, "reload4_button", "{c:primary}‣ 选项1 {}"),
            Api::CFG_SAVE_AND_RELOAD,
        ),
        InlineButton::localized(
            &lang_text_or(state, "reload5_button", "{c:primary}‣ 选项2 {}"),
            Api::CFG_RELOAD,
        ),
    ]];
    (text, buttons)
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

    fn group_ctx(text: &str) -> MessageContext {
        MessageContext {
            chat_id: -100,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Group,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state() -> AppState {
        AppState::new(KoiConfig::default(), builtin_language())
    }

    #[test]
    fn killme_shuts_down_with_bye() {
        let actions = killme(&ctx("/killme"), &state());
        match actions.into_iter().next() {
            Some(Action::Shutdown { text, restart: false }) => {
                let (body, _) = text.expect("应有回复文本");
                assert_eq!(body, "再见~");
            }
            other => panic!("应为 Shutdown，实际 {other:?}"),
        }
    }

    #[test]
    fn restart_requests_reboot() {
        let actions = restart(&ctx("/restart"), &state());
        match actions.into_iter().next() {
            Some(Action::Shutdown { text, restart: true }) => {
                let (body, _) = text.expect("应有回复文本");
                assert!(body.contains("重启"));
            }
            other => panic!("应为 Shutdown(restart)，实际 {other:?}"),
        }
    }

    #[test]
    fn nightshift_toggles_invert_without_persisting() {
        let st = state();
        let before = st.config().image.invert;
        let body = only_text(nightshift(&ctx("/nightshift"), &st));
        assert!(st.config().image.invert != before, "invert 应被切换");
        assert!(body.contains("已启用"), "实际: {body}");

        let body = only_text(nightshift(&ctx("/nightshift"), &st));
        assert_eq!(st.config().image.invert, before);
        assert!(body.contains("已禁用"), "实际: {body}");
    }

    #[test]
    fn leave_in_private_replies_leave4() {
        let body = only_text(leave(&ctx("/leave"), &state()));
        assert!(body.contains("仅能在群组生效"), "实际: {body}");
    }

    #[test]
    fn leave_in_group_requests_leave_chat() {
        let actions = leave(&group_ctx("/leave"), &state());
        assert_eq!(actions, vec![Action::LeaveChat { chat_id: -100 }]);
    }

    #[test]
    fn leave_with_explicit_chat_id_requests_leave_chat() {
        let actions = leave(&ctx("/leave -100123"), &state());
        assert_eq!(actions, vec![Action::LeaveChat { chat_id: -100123 }]);
    }

    #[test]
    fn setantigroup_toggles_and_persists() {
        let dir = std::env::temp_dir().join(format!("koipy_antigroup_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录失败");
        let cfg_path = dir.join("config.yaml");
        std::fs::write(&cfg_path, "bot:\n  antiGroup: false\n").expect("写配置失败");
        let loaded = koipy_core::config::load_file(&cfg_path).expect("读配置失败");

        let st = AppState::new(loaded.config, builtin_language());
        st.set_config_path(cfg_path.clone());
        st.set_data_dir(dir.clone());

        let before = st.config().bot.antiGroup;
        let body = only_text(leave(&ctx("/setantigroup"), &st));
        assert!(st.config().bot.antiGroup != before, "antiGroup 应被切换");
        assert!(body.contains("开启") || body.contains("关闭"), "实际: {body}");
        // 已落盘
        let on_disk = std::fs::read_to_string(&cfg_path).expect("读回失败");
        assert!(on_disk.contains("antiGroup: true"), "应已写盘: {on_disk}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reload_offers_save_and_discard_in_one_row() {
        use crate::query::router::{CallbackRoute, route_str};

        let actions = reload(&ctx("/reload"), &state());
        let [Action::ReplyKeyboard { text, buttons, .. }] = actions.as_slice() else {
            panic!("Expected a reload keyboard");
        };
        assert!(text.contains("保存内存中的配置文件改动并重载"));
        assert!(text.contains("丢弃内存中的改动重新读取配置文件"));
        assert_eq!(buttons.len(), 1);
        let [save, discard] = buttons[0].as_slice() else {
            panic!("Expected two reload options");
        };
        assert_eq!(save.text.trim(), "‣ 选项1");
        assert_eq!(discard.text.trim(), "‣ 选项2");
        assert_eq!(route_str(&save.callback_data), CallbackRoute::CfgSaveAndReload);
        assert_eq!(route_str(&discard.callback_data), CallbackRoute::CfgReload);
    }

    fn only_text(actions: Vec<Action>) -> String {
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. })
            | Some(Action::ReplyEphemeral { text, .. })
            | Some(Action::ReplyKeyboard { text, .. }) => text,
            _ => panic!("必须产出一条回复"),
        }
    }
}
