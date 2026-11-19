//! 邀请测试（对应原版 `bot/impl/command/invite.py`）。
//!
//! 两个入口：
//! - 被邀请方点深链 → `/start <key>_<type>_<params...>` → [`run_invite_pass`]
//! - 被邀请方随后发订阅 → [`deliver_invite_input`] 把它塞进 `session.queue`
//!
//! **等待通道的选择**：用每会话一条 mpsc（[`crate::cache_invite::InviteSession::queue`]），
//! 不用 `AppState::pending_input`。两者查找都是 O(1)，但 `pending_input` 是按 `chat_id`
//! 全局登记的「下一条消息」钩子，会和 `/panel` 的配置编辑抢同一条消息；`InviteSession.queue`
//! 按会话隔离、生命周期跟着会话走，而且 `cache_invite.rs` 已经按原版 1:1 移植好了。

use std::sync::Arc;
use std::time::Duration;

use grammers_client::Client;

use koipy_core::cleaner::parse_url;
use koipy_core::config::model::{KoiConfig, Rule, RuntimeCfg};

use crate::cache::PROCESS_CACHES;
use crate::cache_invite::{
    InviteInput, InviteOrigin, InvitePayload, cleanup_invite_caches, get_invite_session, pop_invite_session_if_current,
    put_invite_session,
};
use crate::query::{
    find_invite_command, get_invite_task_types, invite_builtin_texts, invite_item_selection, script_names,
};
use crate::state::AppState;
use crate::telegram::ops::TelegramOps;

// `edit_message_text` / `delete_message` 是 `MessageOps` 的 trait 方法。
use crate::queue::MessageOps as _;

/// 邀请等待窗口：原版 `invite_pass` 的 `timeout_value` 与 `get_url_from_invite`
/// 的 `_INVITE_WAITING_TIME` 都是 60。
pub const INVITE_WAITING_SECS: u64 = 60;

/// 被邀请方消息的处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteDelivery {
    /// 与邀请无关，继续走正常指令分发。
    NotInvite,
    /// 已投递给等待中的会话，本条消息就此消费。
    Delivered,
    /// 需要回一条文案（语言包键名）。
    Reply(&'static str),
}

/// 被邀请方上传的订阅文档（文件名作为订阅来源名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteDocument {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// 2.1.1 的 `RUNTIME_URL_FIELDS`：邀请展示里需要脱敏的 runtime 字段。
const RUNTIME_URL_FIELDS: &[&str] = &["pingURL", "speedFiles"];

/// 对应 `Rule.invite_print`：四行规则摘要，runtime 里的 URL 字段用 `***` 遮蔽。
pub fn invite_rule_print(rule: &Rule) -> String {
    let runtime = match &rule.runtime {
        Some(value) => serde_yaml::from_value::<RuntimeCfg>(value.clone()).map_or_else(
            |_| serde_yaml::to_string(value).unwrap_or_default().trim().to_string(),
            |rt| rt.to_display(RUNTIME_URL_FIELDS),
        ),
        None => "None".to_string(),
    };
    format!(
        "Rule.name: `{}`\nRule.script: `{}`\nRule.slaveid: `{}`\nRule.runtime: `{runtime}`\n",
        rule.name.clone().unwrap_or_else(|| "None".to_string()),
        py_list(&rule.script),
        py_list(&rule.slaveid),
    )
}

/// 对应 Python `str(list[str])`。
fn py_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|v| format!("'{v}'")).collect();
    format!("[{}]", items.join(", "))
}

/// 对应 `task.py::process_rule` 里与邀请相关的那部分：
/// `rule.script` → 已选脚本，`rule.runtime` → 合并进请求 runtime，
/// `rule.slaveid` → 命中配置的后端 id。
fn apply_rule(
    entry: &mut crate::query::SelectionCache,
    request: &mut crate::miaospeed::task_types::TaskRequest,
    rule: &Rule,
    config: &KoiConfig,
) {
    if !rule.script.is_empty() {
        entry.selected = rule.script.iter().cloned().collect();
    }
    if let Some(serde_yaml::Value::Mapping(map)) = &rule.runtime
        && let Ok(runtime) = serde_yaml::from_value::<RuntimeCfg>(serde_yaml::Value::Mapping(map.clone()))
    {
        request.runtime.from_runtime(&runtime);
    }
    if !rule.slaveid.is_empty() {
        let known: Vec<String> = config
            .slaveConfig
            .parsed_slaves()
            .iter()
            .filter_map(|slave| crate::command::impls::sub::slave_id(slave))
            .map(str::to_string)
            .collect();
        let matched: Vec<String> = rule.slaveid.iter().filter(|id| known.contains(id)).cloned().collect();
        if let Some(first) = matched.first() {
            entry.slave = Some(first.clone());
            entry.slaves = matched;
        }
    }
}

/// 对应 `invite.py::invite_pass`：校验深链 → 回提示 → 等被邀请方发订阅 → 交棒提交。
///
/// 由 `/start <深链>` 触发（原版 `loader.py:189` 把 `/start` 直接转给 `invite_pass`）。
#[allow(clippy::too_many_lines)]
pub async fn run_invite_pass(client: Client, state: Arc<AppState>, chat_id: i64, message_id: i32, params: String) {
    let mut ops = TelegramOps::new(client.clone(), crate::telegram::resolve_parse_mode(&state.config()));
    let lang = state.language();
    let text = |key: &str, fallback: &str| lang.get_or(key, fallback).to_string();

    cleanup_invite_caches(&PROCESS_CACHES);

    // 私聊里 chat_id 就是 user_id（原版 `get_tgid(message)`）。
    let uid = chat_id.to_string();
    let subtext: Vec<String> = params
        .split('_')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if subtext.len() < 3 {
        tracing::warn!(params, "邀请深链参数不全");
        return;
    }

    let config = state.config();
    let task_types = get_invite_task_types(&config.bot.commands, &invite_builtin_texts(&lang));
    if !task_types.contains(&subtext[1]) {
        tracing::info!("{}", text("invite_4", "未找到测试类型，取消验证。"));
        return;
    }

    let Some(session) = get_invite_session(&PROCESS_CACHES, &uid) else {
        let _ = ops
            .send_text(
                chat_id,
                &text("invite_5", "❌ID验证失败，请不要乱用别人的测试哦！"),
                None,
                Some(message_id),
            )
            .await;
        return;
    };
    let (invite_key, source, origin, bot_msg) = {
        let guard = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            guard.invite_key.clone(),
            guard.source_msg,
            guard.origin.clone(),
            guard.bot_msg,
        )
    };
    if invite_key != subtext[0] {
        tracing::info!(uid, session_key = %invite_key, got = %subtext[0], "邀请会话密钥不匹配");
        let _ = ops
            .send_text(
                chat_id,
                &text("invite_5", "❌ID验证失败，请不要乱用别人的测试哦！"),
                None,
                Some(message_id),
            )
            .await;
        return;
    }
    let Some(bot_msg) = bot_msg else {
        tracing::warn!("邀请会话缺少消息句柄");
        pop_invite_session_if_current(&PROCESS_CACHES, &uid, &session);
        return;
    };
    let Some(origin) = origin.or_else(|| source.map(InviteOrigin::from_handle)) else {
        tracing::warn!("邀请会话缺少来源坐标");
        pop_invite_session_if_current(&PROCESS_CACHES, &uid, &session);
        return;
    };

    // 选择器缓存的请求（原版 `SLAVE_REQ_CACHE.pop(msg_key)` + `ACCEPT_CACHE.get(msg_key)`）。
    let msg_key = format!("{}:{}", origin.chat_id, origin.command_message_id);
    let mut entry = state.selection_cache(&msg_key).unwrap_or_default();
    let mut request = entry.request.clone().unwrap_or_default();

    let mut rule_str = String::new();
    if let Some(cmd) = find_invite_command(&config.bot.commands, &subtext[1]) {
        if !cmd.title.is_empty() {
            request.task.name = cmd.title.clone();
        }
        if let Some(rule) = cmd
            .rule
            .as_deref()
            .and_then(|name| config.rules.iter().find(|r| r.name.as_deref() == Some(name)))
        {
            rule_str = format!("\n{}\n{}", text("rule14", ""), invite_rule_print(rule));
            if rule.script.is_empty() {
                let _ = ops
                    .send_text(
                        chat_id,
                        &format!("{}{}", text("invite_17", ""), rule.name.clone().unwrap_or_default()),
                        None,
                        Some(message_id),
                    )
                    .await;
                return;
            }
            apply_rule(&mut entry, &mut request, rule, &config);
        }
    }
    // 原版：`selected` 只在本轮算，最后与缓存的 `selected` 取并集。
    let mut selected = std::collections::BTreeSet::new();
    if entry.selected.is_empty() {
        selected = invite_item_selection(&subtext[1], &script_names(&config), &config.rules);
    }

    // 提示文案（原版 `s_text`）。
    let prompt = format!(
        "{}\n{} {}{rule_str} \n\n{}{INVITE_WAITING_SECS}{}",
        text("invite_6", "✅身份验证成功"),
        text("invite_7", "🚗任务项:"),
        subtext[1],
        text("invite_8", "**接下来请在"),
        text("invite_9", "s内发送Clash配置格式的订阅链接** <过滤器> \n否则任务取消"),
    );
    let Ok(success_id) = ops.send_text(chat_id, &prompt, None, Some(message_id)).await else {
        return;
    };

    // 登记等待队列（原版 `session.queue = asyncio.Queue(1)`）。
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<InviteInput>();
    {
        let mut guard = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.success_msg = Some(crate::cache::MessageHandle {
            chat_id,
            message_id: success_id,
        });
        guard.state = "waiting".to_string();
        guard.queue = Some(tx);
    }
    put_invite_session(&PROCESS_CACHES, &uid, Arc::clone(&session));

    // 邀请方那条消息改成「等待上传订阅」（原版 `bot_mes.edit_text(...invite_10)`）。
    let _ = ops
        .edit_message_text(
            bot_msg.chat_id,
            bot_msg.message_id,
            &format!(
                "{}\n{} {}{rule_str}\n\n{}",
                text("invite_6", "✅身份验证成功"),
                text("invite_7", "🚗任务项:"),
                subtext[1],
                text("invite_10", "⏳正在等待上传订阅链接~"),
            ),
            None,
        )
        .await;

    let received = tokio::time::timeout(Duration::from_secs(INVITE_WAITING_SECS), rx.recv()).await;

    // 无论成败都要摘会话、清缓存（原版 `finally`）。
    pop_invite_session_if_current(&PROCESS_CACHES, &uid, &session);
    cleanup_invite_caches(&PROCESS_CACHES);

    let input = match received {
        Ok(Some(input)) => input,
        Ok(None) => return,
        Err(_) => {
            tracing::info!(uid, "邀请等待超时");
            let _ = ops
                .edit_message_text(
                    bot_msg.chat_id,
                    bot_msg.message_id,
                    &text("invite_13", "❌任务已取消"),
                    None,
                )
                .await;
            return;
        }
    };

    // 成功：确认回执发给被邀请人，任务回执留在原会话。
    let buttons = origin.back_url().map(|url| {
        vec![vec![crate::query::InlineButton::url(
            &text("invite_16", "🔙返回原对话"),
            url,
        )]]
    });
    let _ = ops
        .send_text(
            chat_id,
            &text("invite_14", "✨提交成功，请返回原对话查看测试结果"),
            buttons.as_deref(),
            Some(message_id),
        )
        .await;
    let _ = ops.delete_message(bot_msg.chat_id, bot_msg.message_id, true).await;

    if !input.include.is_empty() {
        request.runtime.includeFilter = input.include.clone();
    }
    if !input.exclude.is_empty() {
        request.runtime.excludeFilter = input.exclude.clone();
    }
    selected.extend(entry.selected.iter().cloned());
    entry.selected = selected;
    // 排序 / 测项 / 后端落到请求上（与 `submit_from_cache` 共用同一套）。
    crate::telegram::callback::apply_selection_cache(&entry, &mut request, &config);
    match &input.data {
        InvitePayload::Document(bytes) => {
            let url = format!("invite://{invite_key}/{}", input.raw);
            let raw = String::from_utf8_lossy(bytes).to_string();
            crate::cache::store_sub_raw(&url, &raw, crate::miaospeed::task_types::now_secs());
            request.task.url = url;
            request.task.site = input.raw.clone();
        }
        InvitePayload::Urls(urls) => {
            request.task.url = urls.first().cloned().unwrap_or_default();
            request.task.site = koipy_core::cleaner::parse_site(&input.raw);
        }
    }
    request.task.addons.insert(
        "start_params".to_string(),
        serde_json::Value::Array(
            params
                .split(' ')
                .map(|p| serde_json::Value::String(p.to_string()))
                .collect(),
        ),
    );
    request
        .task
        .addons
        .insert("is_invite".to_string(), serde_json::Value::Bool(true));
    if let Some(topic_id) = origin.topic_id {
        request
            .task
            .addons
            .insert("topic_id".to_string(), serde_json::Value::from(topic_id));
    }
    // 创建者沿用 /invite 指令发送者，避免被邀请方覆盖。
    if request.task.taskID.is_empty() {
        request.task.taskID = crate::miaospeed::task_types::new_task_id();
    }
    request.task.messageID = Some(i64::from(origin.message_id));
    request.task.chatID = Some(origin.chat_id);
    state.remove_selection_cache(&msg_key);

    // 任务回执发回原会话（原版 `submit_chat` 用 `mes` 作 reply 目标）。
    let lang = state.language();
    let receipt_text = crate::query::submission_text(&lang, &request);
    let receipt_buttons = crate::query::submission_keyboard(&lang, &request);
    let Ok(receipt_id) = ops
        .send_text_in_thread(
            origin.chat_id,
            &receipt_text,
            Some(&receipt_buttons),
            Some(origin.message_id),
            origin.topic_id,
        )
        .await
    else {
        tracing::warn!(chat_id = origin.chat_id, "邀请任务回执发送失败");
        return;
    };

    // 交棒：原版 `ScriptSelector.accept` → `ok` → 提交。这里用「执行已构造请求」
    // 那条通路（`run_selected_task_job` 吃现成的 `TaskRequest`，不会重新规划）。
    crate::telegram::run_selected_task_job(client, state, origin.chat_id, receipt_id, request).await;
}

/// 对应 `invite.py::get_url_from_invite`：把被邀请方发的订阅交给等待中的会话。
///
/// `document` 是被邀请方上传的订阅文档字节（没有则为 `None`）。
pub fn deliver_invite_input(
    state: &AppState,
    chat_id: i64,
    text: &str,
    document: Option<InviteDocument>,
) -> InviteDelivery {
    let uid = chat_id.to_string();
    let Some(session) = get_invite_session(&PROCESS_CACHES, &uid) else {
        return InviteDelivery::NotInvite;
    };
    let (queue, waiting) = {
        let guard = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.queue.clone(), guard.state == "waiting")
    };
    if !waiting {
        return InviteDelivery::NotInvite;
    }
    let Some(queue) = queue else {
        return InviteDelivery::Reply("invite_11");
    };

    let parts: Vec<String> = text.split_whitespace().map(str::to_string).collect();

    if let Some(document) = document {
        if document.bytes.is_empty() {
            return InviteDelivery::Reply("subget_err");
        }
        let include = parts.first().cloned().unwrap_or_default();
        let exclude = parts.get(1).cloned().unwrap_or_default();
        let raw = if document.name.trim().is_empty() {
            "subscription.yaml".to_string()
        } else {
            document.name
        };
        let _ = queue.send(InviteInput {
            data: InvitePayload::Document(document.bytes),
            include,
            exclude,
            raw,
        });
        return InviteDelivery::Delivered;
    }

    let include = parts.get(1).cloned().unwrap_or_default();
    let exclude = parts.get(2).cloned().unwrap_or_default();
    let subcvt = state.config().subconverter.clone();
    let Some(url) = parse_url(text, Some(&subcvt)) else {
        return InviteDelivery::Reply("invite_12");
    };
    if let Some(first) = parts.first()
        && is_in_blacklist(first)
    {
        return InviteDelivery::Reply("invite_15");
    }
    let _ = queue.send(InviteInput {
        data: InvitePayload::Urls(vec![url]),
        include,
        exclude,
        raw: text.to_string(),
    });
    InviteDelivery::Delivered
}

/// 对应 `check.py::is_in_blacklist`：URL 直接命中，或它的域名命中黑名单域名。
fn is_in_blacklist(url: &str) -> bool {
    if koipy_core::collector::blacklist::sub_url_black_list()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(url)
    {
        return true;
    }
    let domain = url_domain(url);
    if domain.is_empty() {
        return false;
    }
    koipy_core::collector::blacklist::sub_domain_black_list()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .0
        .iter()
        .any(|entry| {
            let entry_domain = url_domain(entry);
            domain == entry_domain || domain == entry.trim().to_lowercase()
        })
}

/// `urlparse(url).netloc` 的等价近似：`://` 之后、第一个 `/`/`?`/`#` 之前，去掉 userinfo。
///
/// 没有 scheme 时 Python 的 `netloc` 是空串，这里照搬（黑名单里的裸域名靠
/// [`is_in_blacklist`] 的第二条比较命中）。
fn url_domain(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.rsplit('@').next().unwrap_or(host).to_lowercase()
}

/// 邀请方入口参数（原版 `Invite.invite(target)` 里的 `target`）。
#[derive(Debug, Clone)]
pub struct InviteTarget {
    pub target_chat_id: i64,
    pub target_message_id: i32,
    /// 原始指令消息（选择器缓存键）。
    pub command_message_id: i32,
    /// 被邀请方用户 ID（会话键）。
    pub target_user_id: i64,
    pub owner_id: i64,
    pub owner_name: String,
    pub topic_id: Option<i32>,
}

/// 对应 `selector.py::Invite.invite`：回深链键盘 + 建立邀请会话。
///
/// 拿不到 bot 用户名时静默返回（原版 `if self.username:` 才继续发）。
pub async fn start_invite(client: &Client, state: &Arc<AppState>, target: InviteTarget) -> crate::error::Result<()> {
    cleanup_invite_caches(&PROCESS_CACHES);
    let username = state.bot_username();
    if username.is_empty() {
        tracing::warn!("邀请：拿不到 bot 用户名，跳过");
        return Ok(());
    }
    let config = state.config();
    let lang = state.language();
    let invite_key = crate::text_utils::generate_random_string(8);
    let options = crate::query::build_invite_options(&config.bot.commands, &invite_builtin_texts(&lang));
    let Ok(keyboard) = crate::query::invite_keyboard(&username, &invite_key, &options, None) else {
        return Ok(());
    };

    let ops = TelegramOps::new(client.clone(), crate::telegram::resolve_parse_mode(&config));
    let body = format!(
        "{} **{}** {}",
        lang.get_or("invite_1", "🎯您好,"),
        target.owner_name,
        lang.get_or("invite_2", "为您创建了一个测试任务，请选择测试的类型:"),
    );
    let bot_msg_id = ops
        .send_text_in_thread(
            target.target_chat_id,
            &body,
            Some(&keyboard),
            Some(target.target_message_id),
            target.topic_id,
        )
        .await?;

    let (chat_kind, chat_username) = ops
        .chat_info(target.target_chat_id)
        .await
        .unwrap_or_else(|| (crate::telegram::chat_kind_of(target.target_chat_id), None));
    let session = Arc::new(std::sync::Mutex::new(crate::cache_invite::InviteSession::new(
        target.target_user_id.to_string(),
        invite_key,
    )));
    {
        let mut guard = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.source_msg = Some(crate::cache::MessageHandle {
            chat_id: target.target_chat_id,
            message_id: target.target_message_id,
        });
        guard.origin = Some(InviteOrigin::new(
            target.target_chat_id,
            target.target_message_id,
            target.command_message_id,
            chat_kind,
            chat_username,
            target.topic_id,
        ));
        guard.bot_msg = Some(crate::cache::MessageHandle {
            chat_id: target.target_chat_id,
            message_id: bot_msg_id,
        });
    }
    put_invite_session(&PROCESS_CACHES, &target.target_user_id.to_string(), session);
    Ok(())
}

/// 被邀请方是否正在等待（`handle_update` 用它决定要不要抢这条消息）。
pub fn invite_waiting_for(chat_id: i64) -> bool {
    let uid = chat_id.to_string();
    get_invite_session(&PROCESS_CACHES, &uid)
        .map(|session| {
            let guard = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.state == "waiting"
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use koipy_core::config::model::Rule;

    #[test]
    fn url_domain_matches_netloc() {
        assert_eq!(url_domain("https://a.b/sub?x=1"), "a.b");
        assert_eq!(url_domain("http://user:pw@host:8080/p"), "host:8080");
        assert_eq!(url_domain("a.b/c"), "", "无 scheme 时 netloc 为空（Python 同）");
        assert_eq!(url_domain(""), "");
    }

    #[test]
    fn invite_rule_print_lists_four_fields() {
        let rule = Rule {
            name: Some("r1".to_string()),
            script: vec!["s1".to_string()],
            slaveid: vec!["id1".to_string()],
            ..Default::default()
        };
        let printed = invite_rule_print(&rule);
        assert!(printed.contains("Rule.name: `r1`"), "{printed}");
        assert!(printed.contains("Rule.script:"), "{printed}");
        assert!(printed.contains("Rule.slaveid:"), "{printed}");
        assert!(printed.contains("Rule.runtime:"), "{printed}");
    }

    /// 没有会话 → 与邀请无关，继续正常分发。
    #[test]
    fn deliver_without_session_is_not_invite() {
        let state = AppState::new(
            koipy_core::config::model::KoiConfig::default(),
            crate::state::builtin_language(),
        );
        assert_eq!(
            deliver_invite_input(&state, 900_001, "https://a.b/sub", None),
            InviteDelivery::NotInvite
        );
        assert!(!invite_waiting_for(900_001));
    }

    /// 会话存在但还没进入等待态 → 同样不抢消息。
    #[test]
    fn deliver_ignores_session_that_is_not_waiting() {
        let state = AppState::new(
            koipy_core::config::model::KoiConfig::default(),
            crate::state::builtin_language(),
        );
        let uid = 900_002_i64;
        let session = Arc::new(std::sync::Mutex::new(crate::cache_invite::InviteSession::new(
            uid.to_string(),
            "KEY",
        )));
        put_invite_session(&PROCESS_CACHES, &uid.to_string(), Arc::clone(&session));
        assert_eq!(
            deliver_invite_input(&state, uid, "https://a.b/sub", None),
            InviteDelivery::NotInvite
        );
        assert!(!invite_waiting_for(uid));

        // 进入等待态但没有队列 → 回 invite_11（原版 `temp_queue is None`）。
        session.lock().unwrap().state = "waiting".to_string();
        assert!(invite_waiting_for(uid));
        assert_eq!(
            deliver_invite_input(&state, uid, "https://a.b/sub", None),
            InviteDelivery::Reply("invite_11")
        );
    }

    /// 等待中 + 有队列：合法订阅被投递，非法文本回 `invite_12`。
    #[test]
    fn deliver_parses_and_queues_input() {
        let state = AppState::new(
            koipy_core::config::model::KoiConfig::default(),
            crate::state::builtin_language(),
        );
        let uid = 900_003_i64;
        let session = Arc::new(std::sync::Mutex::new(crate::cache_invite::InviteSession::new(
            uid.to_string(),
            "KEY",
        )));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let mut guard = session.lock().unwrap();
            guard.state = "waiting".to_string();
            guard.queue = Some(tx);
        }
        put_invite_session(&PROCESS_CACHES, &uid.to_string(), Arc::clone(&session));

        // 不是订阅 → invite_12
        assert_eq!(
            deliver_invite_input(&state, uid, "hello world", None),
            InviteDelivery::Reply("invite_12")
        );

        // 订阅 URL → 投递（第 2/3 段作为 include/exclude）
        assert_eq!(
            deliver_invite_input(&state, uid, "https://a.b/sub  inc  exc", None),
            InviteDelivery::Delivered
        );
        let input = rx.try_recv().expect("应已入队");
        assert_eq!(input.include, "inc");
        assert_eq!(input.exclude, "exc");
        match input.data {
            InvitePayload::Urls(urls) => assert_eq!(urls, vec!["https://a.b/sub".to_string()]),
            other => panic!("应为 Urls，实际 {other:?}"),
        }
    }

    /// 文档输入沿用真实文件名，并把 caption 的两个位置参数当过滤器。
    #[test]
    fn deliver_document_keeps_name_and_filters() {
        let state = AppState::new(
            koipy_core::config::model::KoiConfig::default(),
            crate::state::builtin_language(),
        );
        let uid = 900_123_456_i64;
        let session = Arc::new(std::sync::Mutex::new(crate::cache_invite::InviteSession::new(
            uid.to_string(),
            "k",
        )));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let mut guard = session.lock().unwrap();
            guard.state = "waiting".to_string();
            guard.queue = Some(tx);
        }
        put_invite_session(&PROCESS_CACHES, &uid.to_string(), session);

        let delivered = deliver_invite_input(
            &state,
            uid,
            "香港 直连",
            Some(InviteDocument {
                name: "my-subscription.yaml".to_string(),
                bytes: b"proxies: []".to_vec(),
            }),
        );
        assert_eq!(delivered, InviteDelivery::Delivered);
        let input = rx.try_recv().expect("应投递到等待队列");
        assert_eq!(input.raw, "my-subscription.yaml");
        assert_eq!(input.include, "香港");
        assert_eq!(input.exclude, "直连");
        assert!(matches!(input.data, InvitePayload::Document(_)));

        let _ = crate::cache_invite::pop_invite_session(&PROCESS_CACHES, &uid.to_string());
    }

    /// 空文档按原版回 `subget_err`。
    #[test]
    fn deliver_empty_document_reports_error() {
        let state = AppState::new(
            koipy_core::config::model::KoiConfig::default(),
            crate::state::builtin_language(),
        );
        let uid = 900_123_457_i64;
        let session = Arc::new(std::sync::Mutex::new(crate::cache_invite::InviteSession::new(
            uid.to_string(),
            "k",
        )));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let mut guard = session.lock().unwrap();
            guard.state = "waiting".to_string();
            guard.queue = Some(tx);
        }
        put_invite_session(&PROCESS_CACHES, &uid.to_string(), session);

        let delivered = deliver_invite_input(
            &state,
            uid,
            "",
            Some(InviteDocument {
                name: "empty.yaml".to_string(),
                bytes: Vec::new(),
            }),
        );
        assert_eq!(delivered, InviteDelivery::Reply("subget_err"));

        let _ = crate::cache_invite::pop_invite_session(&PROCESS_CACHES, &uid.to_string());
    }

    /// 2.1.1：邀请规则展示必须遮蔽 pingURL / speedFiles。
    #[test]
    fn invite_rule_print_masks_runtime_urls() {
        let runtime: serde_yaml::Value = serde_yaml::from_str(
            "pingURL: https://secret.example/generate_204\nspeedFiles: [https://secret.example/10mb]\nduration: 10\n",
        )
        .unwrap();
        let rule = Rule {
            name: Some("myrule".to_string()),
            script: vec!["netflix".to_string()],
            slaveid: vec!["s1".to_string()],
            runtime: Some(runtime),
            ..Rule::default()
        };
        let text = invite_rule_print(&rule);
        assert!(text.starts_with("Rule.name: `myrule`\n"), "{text}");
        assert!(text.contains("Rule.script: `['netflix']`"), "{text}");
        assert!(text.contains("Rule.slaveid: `['s1']`"), "{text}");
        assert!(text.contains("RuntimeCFG("), "{text}");
        assert!(text.contains("\rpingURL=***"), "{text}");
        assert!(text.contains("\rspeedFiles=***"), "{text}");
        assert!(text.contains("\rduration=10"), "{text}");
        assert!(!text.contains("secret.example"), "URL 泄漏: {text}");
    }

    /// runtime 缺省时按 Python `str(None)` 输出。
    #[test]
    fn invite_rule_print_none_runtime() {
        let rule = Rule {
            name: Some("r".to_string()),
            ..Rule::default()
        };
        assert!(invite_rule_print(&rule).contains("Rule.runtime: `None`"));
    }

    /// `null()` 的展示不应带任何字段。
    #[test]
    fn runtime_display_skips_none_fields() {
        assert_eq!(RuntimeCfg::null().to_display(RUNTIME_URL_FIELDS), "RuntimeCFG()");
    }
}
