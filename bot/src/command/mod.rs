//! 命令解析、注册与分发。
//!
//! 设计取舍（相对原版的一处优化）：**命令处理函数是纯函数** ——
//! 签名是 `fn(&MessageContext, &AppState) -> Vec<Action>`，内部不做任何 I/O，
//! 只产出「要发什么」。真正的网络发送由 telegram 层执行。
//! 这样每条命令都能在没有网络、没有 Telegram 账号的情况下单测。

use std::collections::{BTreeMap, HashSet};

use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

use crate::filters::{self, FloodLimiter, GateVerdict, LicenseGate};
use crate::query::InlineButton;
use crate::state::AppState;

pub mod builtin;
pub mod impls;

/// 会话类型。群组里默认不响应未 @ 的指令（对应原版的隐私模式要求）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Private,
    Group,
    Channel,
}

impl ChatKind {
    pub fn is_group_like(self) -> bool {
        matches!(self, Self::Group | Self::Channel)
    }
}

/// 一条入站消息的抽象视图。与 grammers 类型解耦，便于测试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageContext {
    pub chat_id: i64,
    pub sender_id: Option<i64>,
    /// 发送者 username（不含 @）。grammers 离线拿不到 peer 的 username，
    /// 当前恒为 `None`（见 GAP：按用户名授权暂不生效，ID 授权不受影响）。
    pub sender_username: Option<String>,
    pub message_id: i32,
    pub text: String,
    pub chat_kind: ChatKind,
    pub reply_to_message_id: Option<i32>,
    /// 被回复消息的发送者 ID（`/grant` 回复授权需要）。grammers 离线拿不到，当前恒为 `None`。
    pub reply_to_sender_id: Option<i64>,
    /// 本条消息是否是「回复 bot 自己发的消息」。
    pub replies_to_bot: bool,
    /// 被回复消息的文本（原版 `guess_text` 的兜底来源，任务类指令缺 URL 时使用）。
    ///
    /// 与 pyrogram 的预填不同，grammers 需要一次 `get_reply()` RPC 才能拿到，
    /// 因此由 telegram 层按需填充；纯离线场景恒为 `None`。
    pub reply_text: Option<String>,
}

/// 解析出的指令调用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// 小写化后的指令名（不含 `/` 与 `@target`）。
    pub name: String,
    /// `/cmd@somebot` 里的 `somebot`（小写）。无则为 `None`。
    pub target: Option<String>,
    /// 按空白切分后的参数。
    pub args: Vec<String>,
    /// 未切分的原始参数（保留换行与空格），对应原版对多行参数的处理。
    pub raw_args: String,
}

/// 解析 `/name[@target][?选项] [args]`。不是指令则返回 `None`。
///
/// 与原版过滤器（`bot/myfilters/filters.py`）一致：先按空白切出命令令牌，
/// 再**先按 `?` 去掉选项段、后按 `@` 拆出 target**，剩下部分才是指令名。
/// 因此 `/test`、`/test@bot`、`/test?slave=local`、`/test@bot?slave=local`
/// 都解析为同一个指令名（选项段由 `parse_command_option` 另行解析）。
/// 指令名只允许字母、数字、下划线。
pub fn parse_invocation(text: &str) -> Option<Invocation> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;

    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let head = &rest[..end];
    if head.is_empty() {
        return None;
    }

    // 对应原版：`from_cmd.split("?")[0].split("@")[0]`。
    let name_and_target = head.split('?').next().unwrap_or(head);
    let (name, target) = match name_and_target.split_once('@') {
        Some((name, target)) => (name, Some(target.to_ascii_lowercase())),
        None => (name_and_target, None),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }

    let raw_args = rest[end..].trim().to_string();
    let args = raw_args.split_whitespace().map(str::to_string).collect::<Vec<_>>();

    Some(Invocation {
        name: name.to_ascii_lowercase(),
        target,
        args,
        raw_args,
    })
}

/// 回复格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Plain,
    Html,
    Markdown,
}

/// 文档来源（`/log` 以文件形式发送）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentSource {
    /// 本地文件路径。
    Path(String),
    /// 内存字节 + 文件名。
    Bytes { data: Vec<u8>, name: String },
}

/// 命令产出的动作。纯数据，由 telegram 层执行。
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Reply {
        text: String,
        format: Format,
    },
    /// 带内联键盘的回复（TG-04 按钮）。
    ReplyKeyboard {
        text: String,
        format: Format,
        buttons: Vec<Vec<InlineButton>>,
    },
    /// 回复后 `delete_after_secs` 秒自动删除（TG-05 消息生命周期）。
    ReplyEphemeral {
        text: String,
        format: Format,
        delete_after_secs: u64,
    },
    /// 以文档（文件）形式发送（`/log`），可选 caption 与自动删除秒数。
    SendDocument {
        source: DocumentSource,
        caption: Option<String>,
        delete_after_secs: Option<u64>,
    },
    /// 提交后台任务（`/test` `/speed` …）：telegram 层先回执，再异步执行并回传结果。
    SubmitTask {
        command: String,
        args: Vec<String>,
        options: serde_json::Value,
    },
    /// 提交一个**已构造好**的任务请求（`/re` 复用 `SLAVE_REQ_CACHE` 里上一次的请求）。
    ///
    /// 与 [`Action::SubmitTask`] 的区别：后者从 `command/args/options` 经
    /// `TaskExecutor::plan` **重新构造**请求；这里直接吃现成的 [`TaskRequest`]。
    SubmitPreparedTask {
        request: Box<crate::miaospeed::task_types::TaskRequest>,
    },
    /// `/start <深链参数>`：邀请验证（原版 `invite.py::invite_pass`）。
    ///
    /// 需要等被邀请方在 60 秒内发订阅，是**异步**流程，由 telegram 层就地执行。
    InvitePass {
        params: String,
    },
    /// 邀请方入口：把深链键盘回给目标、并建立邀请会话
    /// （原版 `selector.py::Invite.invite`）。
    InviteStart {
        /// 深链回复的目标消息（原版 `target = reply_to_message or message`）。
        target_chat_id: i64,
        target_message_id: i32,
        /// 邀请方（原版 `get_tgid(target)`）。
        owner_id: i64,
        /// 邀请方显示名（原版 `from_user.first_name` / `sender_chat.title`）。
        owner_name: String,
    },
    /// 以图片形式发送（DRAW-03 `/checkslaves` 的报告图）。
    SendImage {
        data: Vec<u8>,
        name: String,
        caption: Option<String>,
        delete_after_secs: Option<u64>,
    },
    /// 回复文本（若有）后退出/重启进程，对应原版 `/killme` `/restart`。
    ///
    /// 与原版差异：原版 restart 会 `os.execlp` 重新拉起自身；Rust 侧当前只做
    /// 优雅退出（TODO: 重新执行由 supervisor/xtask 承担）。
    Shutdown {
        text: Option<(String, Format)>,
        restart: bool,
    },
    /// 退出指定群组/频道（`/leave`），对应原版 `client.leave_chat(chat_id)`。
    LeaveChat {
        chat_id: i64,
    },
}

impl Action {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::Reply {
            text: text.into(),
            format: Format::Plain,
        }
    }

    pub fn html(text: impl Into<String>) -> Self {
        Self::Reply {
            text: text.into(),
            format: Format::Html,
        }
    }

    /// 带按钮的回复。
    pub fn keyboard(text: impl Into<String>, buttons: Vec<Vec<InlineButton>>) -> Self {
        Self::ReplyKeyboard {
            text: text.into(),
            format: Format::Plain,
            buttons,
        }
    }

    /// N 秒后自动删除的回复。
    pub fn ephemeral(text: impl Into<String>, delete_after_secs: u64) -> Self {
        Self::ReplyEphemeral {
            text: text.into(),
            format: Format::Plain,
            delete_after_secs,
        }
    }
}

/// 命令处理函数签名。
pub type Handler = fn(&MessageContext, &AppState) -> Vec<Action>;

/// 权限级别，对应原版 loader 的 handler 分组（GroupNum.Tourist/User/Admin）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    /// 任何人可用。
    Tourist,
    /// 授权用户（管理员也算，对应 `KoipyFilter.user`，即 `is_member_actor`）。
    User,
    /// 仅管理员（对应 `KoipyFilter.admin`）。
    Admin,
}

/// 指令的访问约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub permission: Permission,
    /// 仅私聊可用（对应原版 `& private`，如 `/start`）。
    pub private_only: bool,
    /// 是否过 license gate（原版只有任务类指令过 `license_filter`）。
    pub requires_license: bool,
}

impl Access {
    pub const fn tourist() -> Self {
        Self {
            permission: Permission::Tourist,
            private_only: false,
            requires_license: false,
        }
    }

    pub const fn user() -> Self {
        Self {
            permission: Permission::User,
            private_only: false,
            requires_license: false,
        }
    }

    pub const fn admin() -> Self {
        Self {
            permission: Permission::Admin,
            private_only: false,
            requires_license: false,
        }
    }

    /// 私聊限定版（原版 `& private`）。
    pub const fn private_only(mut self) -> Self {
        self.private_only = true;
        self
    }

    /// 过 license gate（原版 `& license_filter(...)`）。
    pub const fn licensed(mut self) -> Self {
        self.requires_license = true;
        self
    }
}

/// 指令注册表。
#[derive(Debug, Clone)]
pub struct Registry {
    entries: BTreeMap<&'static str, (Handler, Access)>,
}

impl Registry {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// 注册内置指令。
    ///
    /// 权限对照原版 loader：`/help` `/version` `/id` 是 Tourist；
    /// `/start` 是 Tourist + 仅私聊（`command(["start"]) & private`）。
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register("start", builtin::start, Access::tourist().private_only());
        registry.register("help", builtin::help, Access::tourist());
        registry.register("id", builtin::id, Access::tourist());
        registry.register("version", builtin::version, Access::tourist());
        registry
    }

    /// 内置指令 + TG-03 全部指令。
    ///
    /// 权限逐条对照原版 `bot/init/loader.py::command_loader`：
    /// 任务类指令（test/analyze/topo/speed/uspeed/invite）还过 license gate
    /// （`license_filter(LICENSE)`）。
    pub fn with_all() -> Self {
        let mut registry = Self::with_builtins();
        impls::register_all(&mut registry);
        registry
    }

    pub fn register(&mut self, name: &'static str, handler: Handler, access: Access) {
        self.entries.insert(name, (handler, access));
    }

    pub fn get(&self, name: &str) -> Option<Handler> {
        self.entries.get(name).map(|(handler, _)| *handler)
    }

    pub fn access(&self, name: &str) -> Option<Access> {
        self.entries.get(name).map(|(_, access)| *access)
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.entries.keys().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// 分发决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 执行该指令。
    Handle(Invocation),
    /// 不处理，附带原因（用于调试日志，不发给用户）。
    Ignore(IgnoreReason),
    /// 过滤器拒绝：给用户回一条提示。
    /// 对应原版 `KoipyFilter.admin/user` 的 `msg.reply(lang.is_not_admin/is_not_user)`
    /// 与 `license_filter` 的 `lang.license_limit1`。
    /// 原版回复 10 秒后自动删除（message_delete_queue），自动删除属 TG-05，暂缺。
    Deny { reason: DenyReason, reply: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoreReason {
    NotACommand,
    UnknownCommand(String),
    /// 群组里没有 @ 本 bot，也不是回复 bot 的消息。
    NotAddressed,
    /// 指令是发给**另一个** bot 的。
    AddressedToOther(String),
    /// bypassMode 开启且该指令不是配置里的自定义指令
    /// （原版 `command()` 过滤器内：`if CONFIG.bot.bypassMode and cmd not in custom_cmd`）。
    BypassMode,
    /// 触发私聊限流被丢弃（原版 flood 过滤器 stop_propagation，无回复）。
    FloodLimited,
    /// 指令仅限私聊（原版 `& private` 过滤器不命中）。
    NotInPrivateChat,
}

/// 鉴权拒绝原因（决定日志分类；回复文案见 [`Decision::Deny`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    NotAdmin,
    NotUser,
    License,
}

/// 分发环境：一次更新循环内不变的部分。
pub struct DispatchEnv<'a> {
    pub bot_username: &'a str,
    pub config: &'a KoiConfig,
    pub language: &'a LanguagePack,
    pub license_gate: &'a dyn LicenseGate,
}

impl std::fmt::Debug for DispatchEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DispatchEnv")
            .field("bot_username", &self.bot_username)
            .field("license_gate", &std::any::type_name_of_val(self.license_gate))
            .finish_non_exhaustive()
    }
}

/// 判断一条消息该不该由本 bot 处理。
///
/// 判定顺序对齐原版 handler group 优先级（filters 模块文档有完整对照）：
/// flood → 指令解析 → @target → 群寻址 → bypassMode → 注册表 →
/// private_only → license gate（先于权限，对齐原版 `license & (group|user)`）
/// → 权限。
pub fn decide(ctx: &MessageContext, env: &DispatchEnv<'_>, registry: &Registry, flood: &mut FloodLimiter) -> Decision {
    // 1. flood：原版在 System 组、先于任何指令解析，对所有消息生效（仅私聊/来宾）。
    //    来宾（guest）通道尚未接入（TG-04），此处 include_guest 恒为 false。
    if filters::flood::flood_applies(ctx.chat_kind, false, false) && flood.check(ctx.chat_id, env.config.bot.echoLimit)
    {
        tracing::warn!(chat_id = ctx.chat_id, "⚠️ TPS limit found: 私聊消息触发限流，已丢弃");
        return Decision::Ignore(IgnoreReason::FloodLimited);
    }

    let Some(invocation) = parse_invocation(&ctx.text) else {
        return Decision::Ignore(IgnoreReason::NotACommand);
    };

    if let Some(target) = &invocation.target
        && target != &env.bot_username.to_ascii_lowercase()
    {
        return Decision::Ignore(IgnoreReason::AddressedToOther(target.clone()));
    }

    if ctx.chat_kind.is_group_like() && invocation.target.is_none() && !ctx.replies_to_bot {
        return Decision::Ignore(IgnoreReason::NotAddressed);
    }

    // 2. bypassMode：开启时只有配置里的自定义指令有效。
    if env.config.bot.bypassMode && !is_enabled_custom_command(env.config, &invocation.name) {
        return Decision::Ignore(IgnoreReason::BypassMode);
    }

    let Some(access) = registry.access(&invocation.name) else {
        return Decision::Ignore(IgnoreReason::UnknownCommand(invocation.name));
    };

    // 3. 仅私聊（原版 `& private`）。
    if access.private_only && ctx.chat_kind != ChatKind::Private {
        return Decision::Ignore(IgnoreReason::NotInPrivateChat);
    }

    // 4. license gate（先于权限，对齐原版 & 链的求值顺序）。
    if access.requires_license {
        match env.license_gate.check(ctx, env.config) {
            GateVerdict::Allow => {}
            GateVerdict::Deny(text) => {
                return Decision::Deny {
                    reason: DenyReason::License,
                    reply: text,
                };
            }
        }
    }

    // 5. 权限。sender_id 缺失时按原版 `get_tgid` 的兜底值 -1 处理。
    let actor_id = ctx.sender_id.unwrap_or(-1);
    let username = ctx.sender_username.as_deref();
    match access.permission {
        Permission::Tourist => {}
        Permission::Admin => {
            if !filters::is_admin_actor(&env.config.admin, actor_id, username) {
                let reply = filters::deny_text(env.language, "is_not_admin", filters::IS_NOT_ADMIN_FALLBACK);
                return Decision::Deny {
                    reason: DenyReason::NotAdmin,
                    reply,
                };
            }
        }
        Permission::User => {
            if !filters::is_member_actor(&env.config.admin, &env.config.user, actor_id, username) {
                let reply = filters::deny_text(env.language, "is_not_user", filters::IS_NOT_USER_FALLBACK);
                return Decision::Deny {
                    reason: DenyReason::NotUser,
                    reply,
                };
            }
        }
    }

    Decision::Handle(invocation)
}

/// 配置里启用中的自定义指令名（原版 `cname = _c.name.removeprefix("/")`）。
fn is_enabled_custom_command(config: &KoiConfig, name: &str) -> bool {
    let custom: HashSet<&str> = config
        .bot
        .commands
        .iter()
        .filter(|c| c.enable)
        .map(|c| c.name.strip_prefix('/').unwrap_or(&c.name))
        .filter(|n| !n.is_empty())
        .collect();
    custom.contains(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;
    use crate::filters::PermissiveGate;
    use crate::state::{AppState, builtin_language};
    use koipy_core::config::KoiConfig;

    fn ctx(text: &str, kind: ChatKind) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: kind,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    /// 测试环境：admin=[1]，user=[2]。
    fn mk_env<'a>(
        username: &'a str,
        config: &'a KoiConfig,
        language: &'a LanguagePack,
        gate: &'a PermissiveGate,
    ) -> DispatchEnv<'a> {
        DispatchEnv {
            bot_username: username,
            config,
            language,
            license_gate: gate,
        }
    }

    fn test_config() -> KoiConfig {
        KoiConfig {
            admin: vec![serde_yaml::Value::Number(1.into())],
            user: vec![serde_yaml::Value::Number(2.into())],
            ..KoiConfig::default()
        }
    }

    #[test]
    fn parses_plain_command() {
        let inv = parse_invocation("/help").unwrap_or_else(|| panic!("应解析成功"));
        assert_eq!(inv.name, "help");
        assert!(inv.target.is_none());
        assert!(inv.args.is_empty());
    }

    #[test]
    fn parses_command_with_args_and_target() {
        let inv = parse_invocation("/Test@MyBot a b").unwrap_or_else(|| panic!("应解析成功"));
        assert_eq!(inv.name, "test");
        assert_eq!(inv.target.as_deref(), Some("mybot"));
        assert_eq!(inv.args, vec!["a", "b"]);
        assert_eq!(inv.raw_args, "a b");
    }

    #[test]
    fn keeps_multiline_raw_args() {
        let inv = parse_invocation("/set $.a line1\nline2").unwrap_or_else(|| panic!("应解析成功"));
        assert_eq!(inv.args, vec!["$.a", "line1", "line2"]);
        assert_eq!(inv.raw_args, "$.a line1\nline2");
    }

    #[test]
    fn rejects_non_commands() {
        assert!(parse_invocation("hello").is_none());
        assert!(parse_invocation("/").is_none());
        assert!(parse_invocation("/bad-name").is_none());
        assert!(parse_invocation("/@bot").is_none());
    }

    /// 命令令牌里的 `?选项` 段不参与指令名匹配（对应原版过滤器的 `split("?")[0]`）。
    #[test]
    fn strips_command_options_from_name() {
        let inv = parse_invocation("/test?slave=local https://a.b/sub").unwrap_or_else(|| panic!("应解析成功"));
        assert_eq!(inv.name, "test");
        assert!(inv.target.is_none());
        assert_eq!(inv.args, vec!["https://a.b/sub"]);

        // `@target` 与 `?选项` 同时出现：先剥选项再拆 target。
        let inv =
            parse_invocation("/test@MyBot?slave=local,cn https://a.b/sub").unwrap_or_else(|| panic!("应解析成功"));
        assert_eq!(inv.name, "test");
        assert_eq!(inv.target.as_deref(), Some("mybot"));
        assert_eq!(inv.args, vec!["https://a.b/sub"]);
    }

    #[test]
    fn private_chat_handles_any_known_command() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let mut flood = FloodLimiter::new();
        let decision = decide(
            &ctx("/help", ChatKind::Private),
            &mk_env("mybot", &config, &language, &gate),
            &registry,
            &mut flood,
        );
        assert!(matches!(decision, Decision::Handle(_)));
    }

    #[test]
    fn group_requires_mention_or_reply() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/help", ChatKind::Group), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::NotAddressed)
        ));

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/help@mybot", ChatKind::Group), &env, &registry, &mut flood),
            Decision::Handle(_)
        ));

        let mut replying = ctx("/help", ChatKind::Group);
        replying.replies_to_bot = true;
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&replying, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));
    }

    #[test]
    fn group_ignores_commands_addressed_to_another_bot() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/help@other", ChatKind::Group), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::AddressedToOther(_))
        ));
    }

    #[test]
    fn unknown_command_is_ignored_not_answered() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/nosuch", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::UnknownCommand(_))
        ));
    }

    #[test]
    fn registry_lists_builtins() {
        let registry = Registry::with_builtins();
        let names = registry.names();
        for expected in ["start", "help", "id", "version"] {
            assert!(names.contains(&expected), "缺少指令 {expected}");
        }
    }

    #[test]
    fn handlers_are_pure_and_produce_actions() {
        let state = AppState::new(KoiConfig::default(), builtin_language());
        let registry = Registry::with_builtins();
        let handler = registry.get("version").unwrap_or_else(|| panic!("version 必须注册"));
        let actions = handler(&ctx("/version", ChatKind::Private), &state);
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn flood_limits_rapid_private_messages_even_without_command() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();

        // 第一条（非指令）也计入限流窗口 —— 原版 flood 过滤器对所有消息生效
        assert!(matches!(
            decide(&ctx("hello", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::NotACommand)
        ));
        assert!(matches!(
            decide(&ctx("/version", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::FloodLimited)
        ));
    }

    #[test]
    fn flood_never_applies_to_groups() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();

        let mut mention = ctx("/help@mybot", ChatKind::Group);
        mention.chat_id = -100;
        assert!(matches!(
            decide(&mention, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));
        assert!(matches!(
            decide(&mention, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));
        assert_eq!(flood.tracked_chats(), 0);
    }

    #[test]
    fn start_is_private_only() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/start", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Handle(_)
        ));

        let mut flood = FloodLimiter::new();
        let mut mention = ctx("/start@mybot", ChatKind::Group);
        mention.chat_id = -100;
        assert!(matches!(
            decide(&mention, &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::NotInPrivateChat)
        ));
    }

    #[test]
    fn admin_commands_deny_non_admin_with_reply() {
        let _ = Registry::with_builtins();
        let mut custom = Registry::new();
        custom.register("killme", builtin::version, Access::admin());
        let registry = custom;

        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();

        // user=[2]，用户 2 不是管理员
        let decision = decide(&ctx("/killme", ChatKind::Private), &env, &registry, &mut flood);
        match decision {
            Decision::Deny {
                reason: DenyReason::NotAdmin,
                reply,
            } => {
                assert_eq!(reply, "❌您不是bot的管理员，无法操作~");
            }
            other => panic!("应为 NotAdmin 拒绝，实际 {other:?}"),
        }

        // 管理员 1 通过
        let mut flood = FloodLimiter::new();
        let mut admin_ctx = ctx("/killme", ChatKind::Private);
        admin_ctx.sender_id = Some(1);
        assert!(matches!(
            decide(&admin_ctx, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));
    }

    #[test]
    fn user_commands_accept_admins_and_users() {
        let mut registry = Registry::new();
        registry.register("test", builtin::version, Access::user());

        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);

        let mut flood = FloodLimiter::new();
        let mut user_ctx = ctx("/test", ChatKind::Private);
        user_ctx.sender_id = Some(2);
        assert!(matches!(
            decide(&user_ctx, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));

        let mut flood = FloodLimiter::new();
        let mut admin_ctx = ctx("/test", ChatKind::Private);
        admin_ctx.sender_id = Some(1);
        assert!(matches!(
            decide(&admin_ctx, &env, &registry, &mut flood),
            Decision::Handle(_)
        ));

        let mut flood = FloodLimiter::new();
        // 用户 3 既不是管理员也不在 user 名单
        let mut stranger_ctx = ctx("/test", ChatKind::Private);
        stranger_ctx.sender_id = Some(3);
        let decision = decide(&stranger_ctx, &env, &registry, &mut flood);
        match decision {
            Decision::Deny {
                reason: DenyReason::NotUser,
                reply,
            } => {
                assert_eq!(reply, "❌您没有用户权限，无法使用~");
            }
            other => panic!("应为 NotUser 拒绝，实际 {other:?}"),
        }
    }

    #[test]
    fn bypass_mode_only_allows_enabled_custom_commands() {
        let registry = Registry::with_builtins();
        let mut config = test_config();
        config.bot.bypassMode = true;
        config.bot.commands = vec![koipy_core::config::Command {
            name: "/mycmd".to_string(),
            enable: true,
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();

        assert!(matches!(
            decide(&ctx("/help", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::BypassMode)
        ));
        // 自定义指令在 bypass 下不再报 BypassMode（走注册表查不到 → UnknownCommand）
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/mycmd", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::UnknownCommand(_))
        ));
        // 禁用的自定义指令同样被 bypass 拦截
        config.bot.commands[0].enable = false;
        let env = mk_env("mybot", &config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/mycmd", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::BypassMode)
        ));
    }

    #[test]
    fn license_gate_runs_before_permission() {
        struct DenyGate;
        impl LicenseGate for DenyGate {
            fn check(&self, _ctx: &MessageContext, _config: &KoiConfig) -> GateVerdict {
                GateVerdict::Deny("lic denied".to_string())
            }
        }

        let mut registry = Registry::new();
        registry.register("test", builtin::version, Access::user().licensed());

        let config = test_config();
        let language = builtin_language();
        let env = DispatchEnv {
            bot_username: "mybot",
            config: &config,
            language: &language,
            license_gate: &DenyGate,
        };
        let mut flood = FloodLimiter::new();

        // 用户 3 既无权限也无 license —— 原版 license 在权限之前，应报 license
        let decision = decide(&ctx("/test", ChatKind::Private), &env, &registry, &mut flood);
        match decision {
            Decision::Deny {
                reason: DenyReason::License,
                reply,
            } => {
                assert_eq!(reply, "lic denied");
            }
            other => panic!("应为 License 拒绝，实际 {other:?}"),
        }
    }
}
