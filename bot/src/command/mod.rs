//! Parses incoming commands and dispatches them according to access rules.

use std::collections::{BTreeMap, HashSet};

use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

use crate::filters::{self, FloodLimiter, GateVerdict, LicenseGate};
use crate::query::InlineButton;
use crate::state::AppState;

pub mod builtin;
pub mod impls;

/// Conversation type used for command routing.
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
    /// Sender's Telegram username, when available.
    pub sender_username: Option<String>,
    pub message_id: i32,
    pub text: String,
    pub chat_kind: ChatKind,
    pub reply_to_message_id: Option<i32>,
    /// 被回复消息的发送者 ID（`/grant` 回复授权需要）。grammers 离线拿不到，当前恒为 `None`。
    pub reply_to_sender_id: Option<i64>,
    /// 本条消息是否是「回复 bot 自己发的消息」。
    pub replies_to_bot: bool,
    /// Text of the message being replied to.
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
    /// Unsplit arguments with whitespace and line breaks preserved.
    pub raw_args: String,
}

/// Parses a command name, optional bot mention, and arguments.
pub fn parse_invocation(text: &str) -> Option<Invocation> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;

    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let head = &rest[..end];
    if head.is_empty() {
        return None;
    }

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
    /// Sends a reply with Telegram formatting.
    ReplyRich {
        markdown: String,
        fallback: String,
        buttons: Vec<Vec<InlineButton>>,
    },
    /// Sends a reply with an inline keyboard.
    ReplyKeyboard {
        text: String,
        format: Format,
        buttons: Vec<Vec<InlineButton>>,
    },
    /// Schedules a reply for deletion after a delay.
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
    /// Validates an invitation from a start link.
    InvitePass {
        params: String,
    },
    /// Sends the invitation keyboard and starts waiting for a response.
    InviteStart {
        /// Chat that receives the invitation link.
        target_chat_id: i64,
        target_message_id: i32,
        /// 被邀请方用户 ID（邀请会话按此建键）。
        target_user_id: i64,
        /// Identifier of the user issuing the invitation.
        owner_id: i64,
        /// Display name of the inviter.
        owner_name: String,
    },
    /// Sends an image as a photo or document.
    SendImage {
        data: Vec<u8>,
        name: String,
        caption: Option<String>,
        delete_after_secs: Option<u64>,
        force_document: bool,
    },
    /// Stops the bot after sending any final reply.
    Shutdown {
        text: Option<(String, Format)>,
        restart: bool,
    },
    /// Leaves the selected chat or channel.
    LeaveChat {
        chat_id: i64,
    },
    /// Runs a backend health check outside the message handler.
    CheckSlaves(CheckSlavesJob),
}

/// [`Action::CheckSlaves`] 的后台任务参数（`/checkslave(s)` 的体检现场快照）。
#[derive(Debug)]
pub struct CheckSlavesJob {
    /// `?output=` 形态：`text` / `image` / `json`。
    pub output: String,
    /// `?include=` / `?exclude=`（页脚过滤器行也要用）。
    pub include: String,
    pub exclude: String,
    /// 已按 `include/exclude/slaves` 筛好的后端。
    pub slaves: Vec<koipy_core::config::ParsedSlave>,
    /// 提示消息 id（0 = 尚未发出，由 telegram 层回填）。
    pub bot_msg_id: i32,
    /// `SAFE_LOCK` 的占用句柄：任务结束（含 panic 展开）时由 `Drop` 释放。
    ///
    /// 放在 job 里而不是 telegram 层单独持有，是为了保证「谁占用谁释放」，
    /// 中间任何提前返回 / 异常都不会把锁漏掉。它**不可复制**（同一时刻只有一个
    /// 体检在跑），所以本结构体的 `Clone` 手动实现且不复制名额。
    pub slot: crate::command::impls::sub::CheckSlot,
}

impl Clone for CheckSlavesJob {
    fn clone(&self) -> Self {
        Self {
            output: self.output.clone(),
            include: self.include.clone(),
            exclude: self.exclude.clone(),
            slaves: self.slaves.clone(),
            bot_msg_id: self.bot_msg_id,
            // 名额不随 clone 复制：clone 出来的副本只用于读取参数。
            slot: crate::command::impls::sub::CheckSlot::detached(),
        }
    }
}

impl PartialEq for CheckSlavesJob {
    fn eq(&self, other: &Self) -> bool {
        self.output == other.output
            && self.include == other.include
            && self.exclude == other.exclude
            && self.bot_msg_id == other.bot_msg_id
            && self.slaves.len() == other.slaves.len()
            && self
                .slaves
                .iter()
                .zip(other.slaves.iter())
                .all(|(a, b)| crate::command::impls::sub::same_slave(a, b))
    }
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

    /// rich message 回复（块级排版 + 可选内联按钮）。
    ///
    /// 发送失败时由 telegram 层用 `fallback` 回退普通文本，命令层不需要感知。
    pub fn rich(markdown: impl Into<String>, fallback: impl Into<String>, buttons: Vec<Vec<InlineButton>>) -> Self {
        Self::ReplyRich {
            markdown: markdown.into(),
            fallback: fallback.into(),
            buttons,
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

/// `handler` 是不是任务 handler（[`impls::task::task_stub`]）。
///
/// 独立成函数是为了让 clippy 的 `fn_address_comparisons` 只在这一处被显式处理。
fn task_handler_shim(handler: Handler) -> bool {
    std::ptr::fn_addr_eq(handler, impls::task::task_stub as Handler)
}

/// Minimum access level required to invoke a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    /// 任何人可用。
    Tourist,
    /// Allows authorized users and administrators.
    User,
    /// Restricts access to administrators.
    Admin,
}

/// 指令的访问约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub permission: Permission,
    /// Restricts the command to private chats.
    pub private_only: bool,
    /// Requires a valid license to run the command.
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

    /// Limits this command to private messages.
    pub const fn private_only(mut self) -> Self {
        self.private_only = true;
        self
    }

    /// Enables license checks for this command.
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

    /// Registers the built-in commands and their access rules.
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register("start", builtin::start, Access::tourist().private_only());
        registry.register("help", builtin::help, Access::tourist());
        registry.register("id", builtin::id, Access::tourist());
        registry.register("version", builtin::version, Access::tourist());
        registry
    }

    /// Builds the full command registry.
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

    /// 该指令是否由**任务 handler**（`impls::task::task_stub`）处理，
    /// 即 `test`/`analyze`/`topo`/`speed`/`invite`/`uspeed` 这批。
    ///
    /// 用 [`std::ptr::fn_addr_eq`] 比较而不是 `==`：后者会被 clippy 判为
    /// 「函数指针地址不保证唯一」，而前者是官方给出的语义化比较。
    pub fn is_task_handler(&self, name: &str) -> bool {
        self.get(name).is_some_and(task_handler_shim)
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
///
/// 注意：`PartialEq`/`Eq` 是**手写**的 —— `Handle` 里带了函数指针，
/// derive 出来的实现会去比较函数地址（clippy 判为无意义）。
/// 这里只比较「命中了哪个指令」，对测试与日志足够。
#[derive(Debug, Clone)]
pub enum Decision {
    /// Dispatches the command to the selected handler.
    Handle { invocation: Invocation, handler: Handler },
    /// 不处理，附带原因（用于调试日志，不发给用户）。
    Ignore(IgnoreReason),
    /// Returns an explanation for a denied command.
    Deny { reason: DenyReason, reply: String },
}

impl PartialEq for Decision {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // 函数指针不参与相等判断（见类型文档）。
            (Self::Handle { invocation: a, .. }, Self::Handle { invocation: b, .. }) => a == b,
            (Self::Ignore(a), Self::Ignore(b)) => a == b,
            (Self::Deny { reason: ar, reply: at }, Self::Deny { reason: br, reply: bt }) => ar == br && at == bt,
            _ => false,
        }
    }
}

impl Eq for Decision {}

impl Decision {
    /// 命中的指令名（未命中返回 `None`），便于日志。
    pub fn handled_name(&self) -> Option<&str> {
        match self {
            Self::Handle { invocation, .. } => Some(&invocation.name),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoreReason {
    NotACommand,
    UnknownCommand(String),
    /// 群组里没有 @ 本 bot，也不是回复 bot 的消息。
    NotAddressed,
    /// 指令是发给**另一个** bot 的。
    AddressedToOther(String),
    /// Skips dispatch while bypass mode is active.
    BypassMode,
    /// Drops a private message that exceeds the rate limit.
    FloodLimited,
    /// Rejects a private-only command in a group.
    NotInPrivateChat,
}

/// 鉴权拒绝原因（决定日志分类；回复文案见 [`Decision::Deny`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DenyReason {
    NotAdmin,
    NotUser,
    License,
}

/// 分发环境：一次更新循环内不变的部分。
pub struct DispatchEnv<'a> {
    pub bot_usernames: &'a [String],
    pub config: &'a KoiConfig,
    pub language: &'a LanguagePack,
    pub license_gate: &'a dyn LicenseGate,
}

impl std::fmt::Debug for DispatchEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DispatchEnv")
            .field("bot_usernames", &self.bot_usernames)
            .field("license_gate", &std::any::type_name_of_val(self.license_gate))
            .finish_non_exhaustive()
    }
}

/// Decides whether to handle, reject, or ignore an incoming message.
pub fn decide(ctx: &MessageContext, env: &DispatchEnv<'_>, registry: &Registry, flood: &mut FloodLimiter) -> Decision {
    // Count all private messages toward the rate limit.
    if filters::flood::flood_applies(ctx.chat_kind, false, false) && flood.check(ctx.chat_id, env.config.bot.echoLimit)
    {
        tracing::warn!(chat_id = ctx.chat_id, "⚠️ TPS limit found: 私聊消息触发限流，已丢弃");
        return Decision::Ignore(IgnoreReason::FloodLimited);
    }

    let Some(invocation) = parse_invocation(&ctx.text) else {
        return Decision::Ignore(IgnoreReason::NotACommand);
    };

    if let Some(target) = &invocation.target
        && (target.is_empty() || !env.bot_usernames.iter().any(|name| name.eq_ignore_ascii_case(target)))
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

    // Registered commands take precedence over dynamic task names.
    let (access, handler) = match (registry.access(&invocation.name), registry.get(&invocation.name)) {
        (Some(access), Some(handler)) => (access, handler),
        // 注册表里没有 → 看是不是配置动态并进来的任务指令。
        _ => match dynamic_task_command(env.config, &invocation.name) {
            Some(access) => (access, impls::task::task_stub as Handler),
            None => return Decision::Ignore(IgnoreReason::UnknownCommand(invocation.name)),
        },
    };

    if access.private_only && ctx.chat_kind != ChatKind::Private {
        return Decision::Ignore(IgnoreReason::NotInPrivateChat);
    }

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
            // Anyone in an allowed group can start an invitation.
            let invite_group_allow = invocation.name == "invite"
                && ctx.chat_kind.is_group_like()
                && invite_group_allows(&env.config.bot.inviteGroup, ctx.chat_id);
            if !invite_group_allow && !filters::is_member_actor(&env.config.admin, &env.config.user, actor_id, username)
            {
                let reply = filters::deny_text(env.language, "is_not_user", filters::IS_NOT_USER_FALLBACK);
                return Decision::Deny {
                    reason: DenyReason::NotUser,
                    reply,
                };
            }
        }
    }

    Decision::Handle { invocation, handler }
}

/// Resolves access requirements for dynamically configured task commands.
fn dynamic_task_command(config: &KoiConfig, name: &str) -> Option<Access> {
    impls::task_handler_list(config)
        .contains(name)
        .then(|| Access::user().licensed())
}

/// Checks whether invitations are allowed in the current group.
fn invite_group_allows(values: &[serde_yaml::Value], chat_id: i64) -> bool {
    let (ids, _names) = filters::split_actor_config(values);
    ids.contains(&chat_id)
}

/// Checks whether the named custom command is enabled.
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

    static TEST_USERNAMES: std::sync::LazyLock<[String; 2]> =
        std::sync::LazyLock::new(|| ["mybot".into(), "alias_bot".into()]);

    /// 测试环境：admin=[1]，user=[2]。
    fn mk_env<'a>(config: &'a KoiConfig, language: &'a LanguagePack, gate: &'a PermissiveGate) -> DispatchEnv<'a> {
        DispatchEnv {
            bot_usernames: &TEST_USERNAMES[..],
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

    /// Checks that inline options are excluded from the command name.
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
            &mk_env(&config, &language, &gate),
            &registry,
            &mut flood,
        );
        assert!(matches!(decision, Decision::Handle { .. }));
    }

    #[test]
    fn group_commands_accept_bot_aliases() {
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);
        let registry = Registry::with_builtins();
        for (text, accepted) in [
            ("/help@Alias_Bot", true),
            ("/help@alias_bot_other", false),
            ("/help@", false),
        ] {
            let decision = decide(&ctx(text, ChatKind::Group), &env, &registry, &mut FloodLimiter::new());
            assert_eq!(matches!(decision, Decision::Handle { .. }), accepted, "{text}");
        }
    }

    #[test]
    fn group_requires_mention_or_reply() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/help", ChatKind::Group), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::NotAddressed)
        ));

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/help@mybot", ChatKind::Group), &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));

        let mut replying = ctx("/help", ChatKind::Group);
        replying.replies_to_bot = true;
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&replying, &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));
    }

    #[test]
    fn group_ignores_commands_addressed_to_another_bot() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);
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
        let env = mk_env(&config, &language, &gate);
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

    /// 端到端（离线）：判定出的 handler 真的能被调用，且以**消息里的指令名**
    /// 作为 `command` 进任务构造器 —— 这样 `TaskRuleResolver` 才会去
    /// `bot.commands` 里找同名的 `Command.rule`（配置里没有这条规则时会报错/回提示，
    /// 但**不会**静默无反应）。
    #[test]
    fn custom_rule_command_handler_runs_with_config_command_name() {
        let mut config = test_config();
        config.bot.commands = vec![koipy_core::config::Command {
            name: "/ping".to_string(),
            rule: Some("ping".to_string()),
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);
        let registry = Registry::with_all();
        let state = AppState::new(config.clone(), builtin_language());

        let mut flood = FloodLimiter::new();
        let decision = decide(&ctx("/ping", ChatKind::Private), &env, &registry, &mut flood);
        let Decision::Handle { invocation, handler } = decision else {
            panic!("/ping 应命中，实际 {decision:?}");
        };
        assert_eq!(invocation.name, "ping");
        let actions = handler(&ctx("/ping", ChatKind::Private), &state);
        // 关键是「handler 被真的调用并返回了要给用户看的动作」，
        // 而不是像修复前那样在 telegram 层查不到 handler 直接静默丢弃。
        assert!(!actions.is_empty(), "/ping 必须产出动作（回复或任务提交），实际为空");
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
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();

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
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();

        let mut mention = ctx("/help@mybot", ChatKind::Group);
        mention.chat_id = -100;
        assert!(matches!(
            decide(&mention, &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));
        assert!(matches!(
            decide(&mention, &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));
        assert_eq!(flood.tracked_chats(), 0);
    }

    #[test]
    fn start_is_private_only() {
        let registry = Registry::with_builtins();
        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/start", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Handle { .. }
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
        let env = mk_env(&config, &language, &gate);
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
            Decision::Handle { .. }
        ));
    }

    #[test]
    fn user_commands_accept_admins_and_users() {
        let mut registry = Registry::new();
        registry.register("test", builtin::version, Access::user());

        let config = test_config();
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        let mut flood = FloodLimiter::new();
        let mut user_ctx = ctx("/test", ChatKind::Private);
        user_ctx.sender_id = Some(2);
        assert!(matches!(
            decide(&user_ctx, &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));

        let mut flood = FloodLimiter::new();
        let mut admin_ctx = ctx("/test", ChatKind::Private);
        admin_ctx.sender_id = Some(1);
        assert!(matches!(
            decide(&admin_ctx, &env, &registry, &mut flood),
            Decision::Handle { .. }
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

    /// `bot.inviteGroup`：白名单群里的 `/invite` 对非授权用户也放行（其它指令不放行）。
    #[test]
    fn invite_group_whitelist_allows_strangers_invite_only() {
        let registry = Registry::with_all();
        let language = builtin_language();
        let mut config = test_config();
        config.bot.inviteGroup = vec![serde_yaml::Value::Number(serde_yaml::Number::from(-1001234567890i64))];
        let gate = filters::PermissiveGate::new();
        let env = DispatchEnv {
            config: &config,
            language: &language,
            bot_usernames: &["koipy_bot".into()],
            license_gate: &gate,
        };

        // 群里（群 id 命中白名单）的陌生人发 /invite → 放行。
        let mut group_ctx = ctx("/invite@koipy_bot", ChatKind::Group);
        group_ctx.chat_id = -1001234567890;
        group_ctx.sender_id = Some(999);
        let mut flood = FloodLimiter::new();
        assert!(
            matches!(decide(&group_ctx, &env, &registry, &mut flood), Decision::Handle { .. }),
            "白名单群里的 /invite 应放行"
        );

        // 同一个群里发 /test → 仍然要授权。
        let mut test_ctx = ctx("/test@koipy_bot", ChatKind::Group);
        test_ctx.chat_id = -1001234567890;
        test_ctx.sender_id = Some(999);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&test_ctx, &env, &registry, &mut flood),
            Decision::Deny {
                reason: DenyReason::NotUser,
                ..
            }
        ));

        // 不在白名单的群 → /invite 也要授权。
        let mut other_group = ctx("/invite@koipy_bot", ChatKind::Group);
        other_group.chat_id = -1009999999999;
        other_group.sender_id = Some(999);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&other_group, &env, &registry, &mut flood),
            Decision::Deny {
                reason: DenyReason::NotUser,
                ..
            }
        ));
    }

    #[test]
    fn bypass_mode_only_allows_enabled_custom_commands() {
        let registry = Registry::with_builtins();
        let mut config = test_config();
        config.bot.bypassMode = true;
        config.bot.commands = vec![koipy_core::config::Command {
            name: "/mycmd".to_string(),
            rule: Some("ping".to_string()),
            enable: true,
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();

        assert!(matches!(
            decide(&ctx("/help", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::BypassMode)
        ));
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/mycmd", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Handle { .. }
        ));
        // 禁用的自定义指令同样被 bypass 拦截
        config.bot.commands[0].enable = false;
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/mycmd", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::BypassMode)
        ));
    }

    /// Checks that a custom rule dispatches to the task handler.
    #[test]
    fn custom_rule_command_dispatches_to_task_handler() {
        let registry = Registry::with_all();
        let mut config = test_config();
        config.bot.commands = vec![koipy_core::config::Command {
            name: "ping".to_string(),
            title: "延迟测试".to_string(),
            rule: Some("ping".to_string()),
            enable: true,
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        // 作者用户（user=[2]）在私聊里发 /ping → Handle，且 handler 是 task_stub。
        let mut flood = FloodLimiter::new();
        let decision = decide(&ctx("/ping", ChatKind::Private), &env, &registry, &mut flood);
        let Decision::Handle {
            invocation,
            handler: task_handler,
        } = decision
        else {
            panic!("/ping 应命中，实际 {decision:?}");
        };
        assert_eq!(invocation.name, "ping");
        // 确认真的是任务 handler，而不是随便哪个指令（地址比较用 fn_addr_eq）。
        assert!(
            std::ptr::fn_addr_eq(task_handler, impls::task::task_stub as Handler),
            "/ping 应该交给 task_stub"
        );
        // 任务类指令不在注册表里（由配置动态决定），所以 /test 也不该在。
        assert!(!registry.is_task_handler("test"), "/test 不该静态注册");
        // 但 /test 同样要能命中、且同样交给 task_stub —— 走的是动态清单这条路径。
        let mut flood = FloodLimiter::new();
        let Decision::Handle { handler, .. } = decide(&ctx("/test", ChatKind::Private), &env, &registry, &mut flood)
        else {
            panic!("/test 应命中");
        };
        assert!(
            std::ptr::fn_addr_eq(handler, impls::task::task_stub as Handler),
            "/test 应交给 task_stub"
        );

        // Check that the handler produces an action even without an executor.
        let state = AppState::new(config.clone(), builtin_language());
        let actions = task_handler(&ctx("/ping", ChatKind::Private), &state);
        assert!(
            matches!(actions.first(), Some(Action::Reply { .. })),
            "应产出至少一条动作，实际 {actions:?}"
        );

        // 带了位置参数也照样命中（`/ping https://a.b/sub`）。
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(
                &ctx("/ping https://a.b/sub", ChatKind::Private),
                &env,
                &registry,
                &mut flood
            ),
            Decision::Handle { .. }
        ));

        // 未启用（enable=false）→ 既不在动态清单里，也不在注册表里 → UnknownCommand。
        config.bot.commands[0].enable = false;
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/ping", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::UnknownCommand(_))
        ));

        config.bot.commands[0].enable = true;
        config.bot.commands[0].rule = None;
        let env = mk_env(&config, &language, &gate);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/ping", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Ignore(IgnoreReason::UnknownCommand(_))
        ));
    }

    /// 自定义任务指令的权限与 `/test` 一致：User + license gate。
    #[test]
    fn custom_rule_command_requires_user_and_license() {
        let registry = Registry::with_all();
        let mut config = test_config();
        config.bot.commands = vec![koipy_core::config::Command {
            name: "/ping".to_string(),
            rule: Some("ping".to_string()),
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        // 陌生人（不在 admin/user 里）→ NotUser
        let mut stranger = ctx("/ping", ChatKind::Private);
        stranger.sender_id = Some(999);
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&stranger, &env, &registry, &mut flood),
            Decision::Deny {
                reason: DenyReason::NotUser,
                ..
            }
        ));

        // license 不通过 → License（先于权限）
        struct DenyGate;
        impl LicenseGate for DenyGate {
            fn check(&self, _ctx: &MessageContext, _config: &KoiConfig) -> GateVerdict {
                GateVerdict::Deny("lic denied".to_string())
            }
        }
        let deny_gate = DenyGate;
        let env = DispatchEnv {
            bot_usernames: &["mybot".into()],
            config: &config,
            language: &language,
            license_gate: &deny_gate,
        };
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/ping", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Deny {
                reason: DenyReason::License,
                ..
            }
        ));
    }

    /// 别名组联动同样要作用在**普通分发**上：禁用 `/topo` 会让 `/analyze` 一起失效。
    #[test]
    fn disabling_alias_member_removes_whole_group_from_dispatch() {
        let registry = Registry::with_all();
        let mut config = test_config();
        config.bot.commands = vec![koipy_core::config::Command {
            name: "/topo".to_string(),
            enable: false,
            ..koipy_core::config::Command::default()
        }];
        let language = builtin_language();
        let gate = PermissiveGate::new();
        let env = mk_env(&config, &language, &gate);

        // /analyze 与 /topo 都不再走 dispatch（注册表里仍然有，但动态清单里没了）。
        for cmd in ["/analyze", "/topo"] {
            let mut flood = FloodLimiter::new();
            assert!(
                matches!(
                    decide(&ctx(cmd, ChatKind::Private), &env, &registry, &mut flood),
                    Decision::Ignore(IgnoreReason::UnknownCommand(_))
                ),
                "{cmd} 应因别名组被移除而不再命中"
            );
        }
        // 同组之外的 /test 不受影响。
        let mut flood = FloodLimiter::new();
        assert!(matches!(
            decide(&ctx("/test", ChatKind::Private), &env, &registry, &mut flood),
            Decision::Handle { .. }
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
            bot_usernames: &["mybot".into()],
            config: &config,
            language: &language,
            license_gate: &DenyGate,
        };
        let mut flood = FloodLimiter::new();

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
