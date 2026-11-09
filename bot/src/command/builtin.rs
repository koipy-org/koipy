//! 内置指令实现：`/start` `/help` `/id` `/version`。
//!
//! 全部是纯函数：不碰网络、不读文件，只根据 `MessageContext` 与 `AppState`
//! 产出要发送的内容。
//!
//! `/help` 按原版 `help.py` 分层输出（游客/用户/管理员各见其段）；
//! `/start` 按原版是邀请深链入口，无深链参数时回复 `invite_3`
//! （邀请流程依赖 TG-04/TG-05，本轮保留应答行为）。

use super::{Action, MessageContext};
use crate::state::AppState;

/// 取一条文案，缺失时用兜底值。
fn text(state: &AppState, key: &str, fallback: &str) -> String {
    state
        .language()
        .get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// `help.py` 里的硬编码兜底文案（语言包对应键为空时使用，如实复刻）。
const HELP_TOURIST_FALLBACK: &str = "
**>/help [游客]获取帮助菜单
>/version [游客]输出版本信息(__VERSION__)
>/id [游客]获取你的用户UID信息
>/subinfo [游客受限]查询订阅流量
>/about [游客]关于此bot||
";
const HELP_USER_FALLBACK: &str = "🚗测试指令
**>/test <目标> [用户]发起测试任务
>/topo <目标> [用户]节点出入口分析
>/speed <目标> [用户]下行速度测试
>/uspeed <目标> [用户]上行速度测试
>/invite [用户]邀请一个目标进行测试
>/re [用户]快速重测||

🍿其他指令
**>/checkslave [用户]检查后端在线情况
>/rule [用户]添加规则
>/remove [用户]删除规则
>/demo [用户]展示一些样例
>/license [用户]展示许可证信息
";
const HELP_ADMIN_FALLBACK: &str = ">/reboot [管理]重启整个程序
>/reload [管理]热重载配置文件
>/grant [管理]授权一个目标
>/log [管理]查看日志
>/leave [管理]让bot离开群组
>/nightshift [管理]开启/关闭夜间模式
>/setantigroup [管理]设置防拉群模式
>/panel [管理]打开控制面板
>/get [管理]获取配置文件的某个值
>/set [管理]临时覆写配置文件的某个值
>/lang [管理]切换语言/switch language
>killme [管理]杀死bot的自身进程||
";

/// `/start` —— 原版入口是邀请深链（`invite_pass`）。
///
/// 无深链参数时回复 `invite_3`（与原版一致）；带深链参数时交给 telegram 层的
/// [`crate::telegram::invite::run_invite_pass`]（对应 `invite.py::invite_pass`）。
pub fn start(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args: Vec<&str> = ctx.text.split_whitespace().skip(1).collect();
    if args.is_empty() {
        return vec![Action::plain(text(state, "invite_3", "输入 /help 查看使用说明"))];
    }
    // 深链参数 `<key>_<type>_<params...>` 交给 telegram 层的异步邀请验证
    // （原版 `loader.py:189` 把 `/start` 直接转给 `invite.py::invite_pass`）。
    vec![Action::InvitePass { params: args.join(" ") }]
}

/// `/help` —— 按身份分层输出帮助（原版 `help.py::helps`）。
///
/// 管理员看到全部三段，授权用户看到游客+用户两段，其余只有游客段。
/// 语言包对应键非空时覆盖硬编码兜底（原版 `if lang.help_x:` 语义）。
pub fn help(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let title = text(state, "help_title", "节点测试BOT，可用指令如下：");
    let tail = text(state, "help_tail", "");
    let tourist = section(state, "help_tourist", HELP_TOURIST_FALLBACK);
    let user = section(state, "help_user", HELP_USER_FALLBACK);
    let admin = section(state, "help_admin", HELP_ADMIN_FALLBACK);

    let config = state.config();
    let actor_id = ctx.sender_id.unwrap_or(-1);
    let username = ctx.sender_username.as_deref();
    let body = if crate::filters::is_admin_actor(&config.admin, actor_id, username) {
        format!("{title}\n{tourist}\n{user}\n{admin}\n{tail}")
    } else if crate::filters::is_member_actor(&config.admin, &config.user, actor_id, username) {
        format!("{title}\n{tourist}\n{user}\n{tail}")
    } else {
        format!("{title}\n{tourist}\n{tail}")
    };
    // 原版把回复排进 message_delete_queue（10 秒删除）。
    vec![Action::ephemeral(body, 10)]
}

/// 语言包键非空时用语言包，否则用硬编码兜底。
fn section(state: &AppState, key: &str, fallback: &str) -> String {
    let pack = state.language();
    let localized = pack.get(key).unwrap_or("").replace("__VERSION__", koipy_core::VERSION);
    if localized.is_empty() {
        fallback.replace("__VERSION__", koipy_core::VERSION)
    } else {
        localized
    }
}

/// `/id` —— 输出发送者与群组 ID（原版 `myuid` 的核心两行）。
///
/// 与原版差异：原版还会以折叠引用输出 pyrogram 对象的完整 `str()` 形式，
/// 该形式不可复刻；群聊里原版 20 秒自动删除（TG-05）。
pub fn id(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let uid_label = text(state, "born_3", "您的UID为");
    let chat_label = text(state, "born_5", "群组ID: ");
    let body = format!(
        "{uid_label} `{}`\n{chat_label}`{}`",
        ctx.sender_id.unwrap_or(0),
        ctx.chat_id
    );
    vec![Action::plain(body)]
}

/// `/version` —— 版本、提交哈希、编译时间（原版 `info.py::version`/`botinfo`）。
///
/// 与原版差异：原版回复 10 秒后自动删除（message_delete_queue，TG-05）。
pub fn version(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    // 原版 info.py::version 回复 10 秒后自动删除。
    vec![Action::ephemeral(crate::command::impls::info::botinfo(state), 10)]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;

    fn ctx() -> MessageContext {
        MessageContext {
            chat_id: -1001234567890,
            sender_id: Some(987654321),
            sender_username: None,
            message_id: 42,
            text: "/id".to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state() -> AppState {
        AppState::new(KoiConfig::default(), builtin_language())
    }

    fn admin_state() -> AppState {
        let config = KoiConfig {
            admin: vec![serde_yaml::Value::Number(987654321.into())],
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
    fn start_without_args_replies_invite_hint() {
        let body = only_text(start(&ctx(), &state()));
        assert!(body.contains("/help"), "应回复 invite_3: {body}");
    }

    #[test]
    fn start_with_deeplink_args_routes_to_invite_pass() {
        let mut context = ctx();
        context.text = "/start AbCdEf_test_xyz".to_string();
        // 深链交给 telegram 层的异步邀请验证（原版 `loader.py:189`）。
        match &start(&context, &state())[0] {
            Action::InvitePass { params } => assert_eq!(params, "AbCdEf_test_xyz"),
            other => panic!("应路由到 InvitePass，实际 {other:?}"),
        }
    }

    #[test]
    fn help_shows_tourist_section_for_strangers() {
        let body = only_text(help(&ctx(), &state()));
        assert!(body.contains("节点测试BOT"), "应包含标题: {body}");
        assert!(body.contains("/help"), "应包含游客段: {body}");
        assert!(!body.contains("/test <目标>"), "陌生人不应看到用户段: {body}");
        assert!(!body.contains("/reboot"), "陌生人不应看到管理员段: {body}");
    }

    #[test]
    fn help_shows_user_section_for_members() {
        let config = KoiConfig {
            user: vec![serde_yaml::Value::Number(987654321.into())],
            ..KoiConfig::default()
        };
        let st = AppState::new(config, builtin_language());
        let body = only_text(help(&ctx(), &st));
        assert!(body.contains("/test <目标>"), "用户段: {body}");
        assert!(!body.contains("/reboot"), "不应包含管理员段: {body}");
    }

    #[test]
    fn help_shows_all_sections_for_admins() {
        let body = only_text(help(&ctx(), &admin_state()));
        assert!(body.contains("/test <目标>"), "用户段: {body}");
        assert!(body.contains("/reboot"), "管理员段: {body}");
        assert!(body.contains("killme"), "实际: {body}");
    }

    #[test]
    fn id_reports_uid_and_chat() {
        let body = only_text(id(&ctx(), &state()));
        assert!(body.contains("987654321"), "应包含发送者 ID: {body}");
        assert!(body.contains("-1001234567890"), "应包含会话 ID: {body}");
    }

    #[test]
    fn version_reports_botinfo_fields() {
        let body = only_text(version(&ctx(), &state()));
        assert!(body.contains(env!("CARGO_PKG_VERSION")));
        assert!(body.contains("Bot版本"), "实际: {body}");
        assert!(body.contains("提交哈希"), "实际: {body}");
        assert!(body.contains("编译时间"), "实际: {body}");
    }
}
