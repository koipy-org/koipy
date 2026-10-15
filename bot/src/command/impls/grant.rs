//! `/grant` `/ungrant` —— 授权用户管理。对应 Python `grant.py`。

use serde_yaml::Value;

use super::{getargs, invoked_name, lang_text, value_as_i64};
use crate::command::{Action, MessageContext};
use crate::state::AppState;

/// `/grant`（授权）与 `/ungrant`（移除授权），别名复用一个 handler。
///
/// 支持两种输入：回复一条消息（授权其发送者），或在参数里给出一串 UID。
pub fn grant(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let reverse = invoked_name(ctx) != "grant";

    // 目标：优先回复消息的发送者，否则取参数列表（原版 check_argnum(num=2)）。
    let grant_target: Vec<i64> = match ctx.reply_to_sender_id {
        Some(reply_id) => vec![reply_id],
        None => {
            let args = getargs(&ctx.text, ' ');
            if args.len() < 2 {
                return vec![Action::plain(lang_text(state, "usage_grant"))];
            }
            // 原版：`[int(i) for i in grant_target]`，任一项非法则整体置空。
            args[1..]
                .iter()
                .map(|s| s.trim().parse::<i64>().ok())
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default()
        }
    };

    if grant_target.is_empty() {
        // 原版提示 10 秒后自动删除（TG-05）。
        return vec![Action::plain(lang_text(state, "error_3"))];
    }

    let mut users: Vec<i64> = state.config().user.iter().filter_map(value_as_i64).collect();
    for target in &grant_target {
        if reverse {
            users.retain(|u| u != target);
        } else if !users.contains(target) {
            users.push(*target);
        }
    }

    let mut config = (*state.config()).clone();
    config.user = users.into_iter().map(Value::from).collect();

    match state.commit_config(config) {
        Ok(()) => {
            let key = if reverse { "grant_2" } else { "grant_1" };
            // 原版直接拼接 Python 列表 repr：`f"{suc_text}{grant_target}"`。
            vec![Action::plain(format!("{}{:?}", lang_text(state, key), grant_target))]
        }
        Err(err) => {
            tracing::error!(error = %err, "授权保存失败");
            vec![Action::plain(
                lang_text(state, "error").trim_end_matches(':').to_string(),
            )]
        }
    }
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

    fn state(user: &[i64]) -> AppState {
        let config = KoiConfig {
            user: user.iter().map(|i| Value::from(*i)).collect(),
            ..KoiConfig::default()
        };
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
    fn grant_adds_uids_and_persists_in_memory() {
        let st = state(&[1, 2]);
        let body = only_text(grant(&ctx("/grant 3 4"), &st));
        assert!(body.contains("被加入"), "实际: {body}");
        assert!(body.contains("[3, 4]"), "应包含目标列表: {body}");
        let users: Vec<i64> = st.config().user.iter().filter_map(value_as_i64).collect();
        assert_eq!(users, vec![1, 2, 3, 4]);
    }

    #[test]
    fn grant_deduplicates_existing_users() {
        let st = state(&[1, 2]);
        let _ = grant(&ctx("/grant 2 3"), &st);
        let users: Vec<i64> = st.config().user.iter().filter_map(value_as_i64).collect();
        assert_eq!(users, vec![1, 2, 3]);
    }

    #[test]
    fn ungrant_removes_uids() {
        let st = state(&[1, 2, 3]);
        let body = only_text(grant(&ctx("/ungrant 2"), &st));
        assert!(body.contains("被移出"), "实际: {body}");
        let users: Vec<i64> = st.config().user.iter().filter_map(value_as_i64).collect();
        assert_eq!(users, vec![1, 3]);
    }

    #[test]
    fn grant_rejects_non_numeric_uid() {
        let st = state(&[1]);
        let body = only_text(grant(&ctx("/grant abc"), &st));
        assert!(body.contains("全数字"), "应回复 error_3: {body}");
    }

    #[test]
    fn grant_without_args_replies_usage() {
        let st = state(&[]);
        let body = only_text(grant(&ctx("/grant"), &st));
        assert!(body.contains("使用方法"), "应回复 usage_grant: {body}");
    }

    #[test]
    fn grant_via_reply_uses_replied_sender() {
        let st = state(&[]);
        let mut context = ctx("/grant");
        context.reply_to_sender_id = Some(42);
        let body = only_text(grant(&context, &st));
        assert!(body.contains("[42]"), "实际: {body}");
        let users: Vec<i64> = st.config().user.iter().filter_map(value_as_i64).collect();
        assert_eq!(users, vec![42]);
    }

    #[test]
    fn grant_persists_to_config_file() {
        let dir = std::env::temp_dir().join(format!("koipy_grant_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录失败");
        let cfg_path = dir.join("config.yaml");
        std::fs::write(&cfg_path, "user: [1]\n").expect("写配置失败");
        let loaded = koipy_core::config::load_file(&cfg_path).expect("读配置失败");

        let st = AppState::new(loaded.config, builtin_language());
        st.set_config_path(cfg_path.clone());
        st.set_data_dir(dir.clone());

        let _ = grant(&ctx("/grant 77"), &st);
        let on_disk = std::fs::read_to_string(&cfg_path).expect("读回失败");
        assert!(on_disk.contains("77"), "应已写盘: {on_disk}");

        std::fs::remove_dir_all(&dir).ok();
    }
}
