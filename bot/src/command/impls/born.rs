//! 首条私聊消息成为管理员，对应 Python `bot/impl/command/born.py`。
//!
//! 原版在启动时若 `CONFIG.admin` 为空，就注册一个「私聊首条消息」handler，
//! 把发送者写入 `CONFIG.admin`、落盘并重启，然后移除自身。
//! Rust 侧没有 pyrogram 那样的运行时 handler 注册，这里移植**判定逻辑**
//! （[`promotion_target`]）与处理体（[`born`]）；「监听私聊首条消息」的接线
//! 见 `// TODO:` 标记。

use serde_yaml::Value;

use koipy_core::config::KoiConfig;

use super::lang_text;
use crate::command::{Action, Format, MessageContext};
use crate::state::AppState;

/// 判定「是否应把该发送者提升为管理员」，返回要写入的 UID。
///
/// 对应原版两处判断：
/// - `if not bool(admin)`：仅当 admin 列表为空时才有 born 机会；
/// - `if admin_id:`：发送者 ID 必须为真值（0 / 缺失视为无效）。
pub fn promotion_target(admin: &[Value], sender_id: Option<i64>) -> Option<i64> {
    if !admin.is_empty() {
        return None;
    }
    match sender_id {
        Some(id) if id != 0 => Some(id),
        _ => None,
    }
}

/// 启动时的「born 待命」判定：`CONFIG.admin` 为空时，进程需要监听私聊首条消息
/// 以确定管理员（对应原版启动时 `if not CONFIG.admin: app.add_handler(...)`）。
///
/// 入口（`app/src/main.rs`）用它决定是否打印待命提示；真正的消息处理由
/// [`born`] 承担（接线点见其文档）。
pub fn born_armed(config: &KoiConfig) -> bool {
    config.admin.is_empty()
}

/// 对应 `born.py::waiting_born` 的判定 + 处理体。
///
/// 返回空 `Vec` 表示「不需要 born」：已有管理员，或发送者 ID 无效。
///
/// 接线点：`bot/src/telegram/mod.rs::handle_update` 的 `NewMessage` 分支
/// （私聊且 [`born_armed`] 为真时先于一切其它 handler 执行，对应原版
/// group=-100 的 `MessageHandler(waiting_born, filters.private)`）。
/// 命中时返回管理员回复 + `Shutdown{restart:true}`。
pub fn born(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let admin = state.config().admin.clone();
    let Some(admin_id) = promotion_target(&admin, ctx.sender_id) else {
        return Vec::new();
    };

    // 对应 `CONFIG.admin.append(...)` + `CONFIG.reload(CONFIG_PATH)`。
    let mut config = (*state.config()).clone();
    config.admin.push(Value::from(admin_id));
    if let Err(err) = state.commit_config(config) {
        tracing::error!(error = %err, "born: 管理员落盘失败");
        return Vec::new();
    }

    // 对应 `f"{lang.born_2}\n{lang.uid}: {admin_id}\n{lang.username}: {username}"`。
    // Python 里 username 为 None 时 `f"{None}"` 得到 "None"，这里保持一致。
    let username = ctx.sender_username.clone().unwrap_or_else(|| "None".to_string());
    let text = format!(
        "{}\n{}: {}\n{}: {}",
        lang_text(state, "born_2"),
        lang_text(state, "uid"),
        admin_id,
        lang_text(state, "username"),
        username,
    );
    tracing::info!(admin_id = admin_id, "已初始化管理员");

    // 原版最后 `await restart(client, message)` → 回 `lang.reboot2` 并重启。
    vec![
        Action::plain(text),
        Action::Shutdown {
            text: Some((lang_text(state, "reboot2"), Format::Plain)),
            restart: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;

    fn ctx(sender_id: Option<i64>, username: Option<&str>) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id,
            sender_username: username.map(str::to_string),
            message_id: 3,
            text: "hi".to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state(admin: &[i64]) -> AppState {
        let config = KoiConfig {
            admin: admin.iter().map(|i| Value::from(*i)).collect(),
            ..KoiConfig::default()
        };
        AppState::new(config, builtin_language())
    }

    #[test]
    fn promotion_target_requires_empty_admin_and_truthy_id() {
        // Python: `not bool(admin)` 且 `if admin_id:`。
        assert_eq!(promotion_target(&[], Some(42)), Some(42));
        assert_eq!(promotion_target(&[], None), None);
        assert_eq!(promotion_target(&[], Some(0)), None);
        assert_eq!(promotion_target(&[Value::from(1)], Some(42)), None);
    }

    #[test]
    fn born_armed_only_when_admin_empty() {
        let mut config = KoiConfig::default();
        assert!(born_armed(&config), "空 admin 应待命");
        config.admin = vec![Value::from(1)];
        assert!(!born_armed(&config), "已有管理员不应待命");
    }

    #[test]
    fn born_promotes_first_private_sender() {
        let st = state(&[]);
        let actions = born(&ctx(Some(42), Some("bob")), &st);

        // Python 实测文案：born_2 + UID + username。
        let expected = "✅初始化成功，您已被确定成管理员，已将您的身份写入到配置文件~\nUID: 42\n用户名: bob";
        match actions.first() {
            Some(Action::Reply { text, .. }) => assert_eq!(text, expected),
            other => panic!("首条应为 born_2 回复，实际 {other:?}"),
        }
        match actions.get(1) {
            Some(Action::Shutdown { text, restart: true }) => {
                let (body, _) = text.as_ref().expect("应有 reboot2 文本");
                assert!(body.contains("重启"), "实际: {body}");
            }
            other => panic!("第二条应为 Shutdown(restart)，实际 {other:?}"),
        }

        let admin: Vec<i64> = st.config().admin.iter().filter_map(|v| v.as_i64()).collect();
        assert_eq!(admin, vec![42]);
    }

    #[test]
    fn born_missing_username_renders_python_none() {
        let st = state(&[]);
        let actions = born(&ctx(Some(7), None), &st);
        match actions.first() {
            Some(Action::Reply { text, .. }) => {
                assert!(text.contains("用户名: None"), "实际: {text}");
            }
            other => panic!("应为回复，实际 {other:?}"),
        }
    }

    #[test]
    fn born_is_noop_when_admin_exists() {
        let st = state(&[1]);
        assert!(born(&ctx(Some(42), Some("bob")), &st).is_empty());
        let admin: Vec<i64> = st.config().admin.iter().filter_map(|v| v.as_i64()).collect();
        assert_eq!(admin, vec![1], "已有管理员时不应改动");
    }

    #[test]
    fn born_is_noop_without_sender_id() {
        let st = state(&[]);
        assert!(born(&ctx(None, None), &st).is_empty());
        assert!(st.config().admin.is_empty());
    }

    #[test]
    fn born_persists_to_config_file() {
        let dir = std::env::temp_dir().join(format!("koipy_born_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录失败");
        let cfg_path = dir.join("config.yaml");
        std::fs::write(&cfg_path, "admin: []\n").expect("写配置失败");
        let loaded = koipy_core::config::load_file(&cfg_path).expect("读配置失败");

        let st = AppState::new(loaded.config, builtin_language());
        st.set_config_path(cfg_path.clone());
        st.set_data_dir(dir.clone());

        let _ = born(&ctx(Some(99), Some("alice")), &st);
        let on_disk = std::fs::read_to_string(&cfg_path).expect("读回失败");
        assert!(on_disk.contains("99"), "应已写盘: {on_disk}");

        std::fs::remove_dir_all(&dir).ok();
    }
}
