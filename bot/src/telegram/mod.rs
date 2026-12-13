//! Telegram 接入层（grammers）。
//!
//! 职责边界：本模块只做「把 Telegram 的消息翻译成 [`MessageContext`]」和
//! 「把 [`Action`] 发回 Telegram」，业务判断全在 [`crate::command`] 里。
//! CallbackQuery 的执行编排在 [`callback`]，消息操作封装在 [`ops`]。

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grammers_client::message::InputMessage;
use grammers_client::sender::{ConnectionParams, UpdatesConfiguration};
use grammers_client::session::storages::MemorySession;
use grammers_client::session::types::{PeerId, PeerKind};
use grammers_client::tl;
use grammers_client::update::Update;
use grammers_client::{Client, SenderPool};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use koipy_core::config::BotCredentials;

use crate::command::{self, Action, ChatKind, Decision, DispatchEnv, Format, IgnoreReason, MessageContext, Registry};
use crate::error::{Error, Result};
use crate::filters::{FloodLimiter, PermissiveGate};
use crate::queue::MessageOps;
use crate::state::AppState;

pub mod callback;
pub mod guest;
pub mod invite;
pub mod ops;

/// 连接重试配置
#[derive(Debug, Clone)]
struct RetryConfig {
    /// 延迟序列（毫秒）
    delays: Vec<u64>,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            delays: vec![
                5_000,   // 5s
                10_000,  // 10s
                30_000,  // 30s
                60_000,  // 1min
                300_000, // 5min
                600_000, // 10min
                         // 之后保持 10min
            ],
        }
    }
}

/// 内置语言的资源相对路径（对应原版 `load_tr_config` 里的硬编码条目）。
///
/// 原版：
/// ```python
/// self.translation['zh_CN'] = Translation()                      # 空包 = 内置中文
/// en_us_loc_file = Path(HOME_DIR) / "resources/localization/en-us.yml"
/// ...
/// self.translation['en_us'] = en_us_translation
/// ```
pub const BUILTIN_ZH_CN: &str = "zh_CN";
pub const BUILTIN_EN_US: &str = "en_us";
const BUILTIN_EN_US_RESOURCE: &str = "resources/localization/en-us.yml";
/// 订阅文件大小上限（原版 `bot/config.py::SUB_SIZE_LIMIT`）。
const SUB_SIZE_LIMIT: i64 = 10 * 1024 * 1024;

/// 可选语言表：键 = 语言码，值 = 该语言的资源文件相对路径（`None` 表示内置内容）。
///
/// 对应原版 `SYS_CONFIG.translation` 的键集：**总是**先放入内置的 `zh_CN` 与
/// `en_us`，再用 `translation.resources` 里加载成功的条目覆盖/追加
/// （原版 `load_tr_config` 的 `self.translation[k] = translation`）。
///
/// 这正是 `/lang` 按钮的来源：原版按钮遍历的就是 `SYS_CONFIG.translation.keys()`，
/// 所以即使配置里没写 `translation.resources`，也一定有 `zh_CN` / `en_us` 两个选项。
pub fn available_languages(
    config: &koipy_core::config::KoiConfig,
    base_dir: &std::path::Path,
) -> Vec<(String, Option<std::path::PathBuf>)> {
    use std::collections::BTreeMap;

    let mut table: BTreeMap<String, Option<std::path::PathBuf>> = BTreeMap::new();
    // 1) 内置中文（空覆盖 = 就用编译期嵌入的 zh-CN.yml）。
    table.insert(BUILTIN_ZH_CN.to_string(), None);
    // 2) 内置英文：只有文件真的存在才登记（原版 `load_translation_resource`
    //    找不到文件就跳过并告警）。
    let en_us = base_dir.join(BUILTIN_EN_US_RESOURCE);
    if en_us.is_file() {
        table.insert(BUILTIN_EN_US.to_string(), Some(en_us));
    } else {
        tracing::debug!(path = %en_us.display(), "内置 en-us 语言包不存在，跳过");
    }
    // 3) 配置里的自定义资源（原版会校验文件存在且可解析；这里在加载期再判）。
    for (code, relative) in &config.translation.resources {
        let candidate = std::path::Path::new(relative);
        let path = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            base_dir.join(candidate)
        };
        table.insert(code.clone(), Some(path));
    }
    table.into_iter().collect()
}

/// 语言码是否可用（原版 `CONFIG.translation.lang in SYS_CONFIG.translation`）。
pub fn is_available_language(config: &koipy_core::config::KoiConfig, base_dir: &std::path::Path, code: &str) -> bool {
    available_languages(config, base_dir)
        .iter()
        .any(|(known, _)| known == code)
}

/// 刷新语言包到指定语言（对应原版 `refresh_lang` 的逐字段覆盖语义：
/// 以内置 zh-CN 为基底，新语言包覆盖其上；缺失键保留旧值）。
///
/// 返回 `false` 表示语言码不可用或文件加载失败。
pub(crate) fn refresh_language(state: &AppState, code: &str) -> bool {
    use koipy_core::localization::LanguagePack;

    let config = state.config();
    let base = state.resources_dir().or_else(|| state.data_dir()).unwrap_or_default();
    let Some((_, resource)) = available_languages(&config, &base)
        .into_iter()
        .find(|(known, _)| known == code)
    else {
        return false;
    };
    // 内置条目：直接以内置包为准（`en_us` 仍要从文件覆盖）。
    let Some(path) = resource else {
        state.replace_language(crate::state::builtin_language());
        return true;
    };
    match LanguagePack::from_yaml_file(&path) {
        Ok(overlay) => {
            let mut pack = crate::state::builtin_language();
            pack.merge_over(&overlay);
            state.replace_language(pack);
            true
        }
        Err(err) => {
            warn!(path = %path.display(), error = %err, "语言包刷新失败");
            false
        }
    }
}

/// 从配置构造连接参数，主要是把 `bot.proxy` / `bot.ipv6` 接上。
///
/// grammers 支持 `socks5://` 和 `http://` 代理（fork 版本）。
fn connection_params(config: &koipy_core::config::KoiConfig) -> ConnectionParams {
    let mut params = ConnectionParams {
        device_model: "koipy-rust".to_string(),
        system_version: std::env::consts::OS.to_string(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        use_ipv6: config.bot.ipv6,
        ..ConnectionParams::default()
    };

    if let Some(proxy) = config.bot.proxy.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        if proxy.starts_with("socks5://") {
            params.proxy_url = Some(proxy.to_string());
            info!("Telegram 使用 SOCKS5 代理: {}", proxy);
        } else if proxy.starts_with("http://") || proxy.starts_with("https://") {
            params.proxy_url = Some(proxy.to_string());
            info!("Telegram 使用 HTTP CONNECT 代理: {}", proxy);
        } else {
            warn!(proxy, "未识别的代理协议，已忽略");
        }
    }
    params
}

/// 只做一次登录自检：连接 + `bot_sign_in`，然后立刻退出。
///
/// **不消费任何更新**（不调用 `stream_updates`，因此不会触发 `updates.getDifference`），
/// 所以不会和正在运行的实例抢消息。用于部署前的连通性验证。
pub async fn probe(credentials: &BotCredentials, config: &koipy_core::config::KoiConfig) -> Result<ProbeReport> {
    let session = Arc::new(MemorySession::default());
    let pool = SenderPool::with_configuration(Arc::clone(&session), credentials.api_id, connection_params(config));
    let SenderPool {
        runner,
        handle,
        updates: _updates,
    } = pool;
    let runner_task: JoinHandle<()> = tokio::spawn(async move { runner.run().await });
    let client = Client::new(handle);

    let result = client.bot_sign_in(&credentials.bot_token, &credentials.api_hash).await;

    let report = match result {
        Ok(user) => Ok(ProbeReport {
            id: user.id().bare_id().unwrap_or_default(),
            username: user.username().map(str::to_string),
            display_name: user.full_name(),
        }),
        Err(err) => Err(Error::SignIn(err.to_string())),
    };

    runner_task.abort();
    report
}

/// 登录自检结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub id: i64,
    pub username: Option<String>,
    pub display_name: String,
}

/// 带指数退避的登录重试
async fn bot_sign_in_with_retry(
    client: &Client,
    credentials: &BotCredentials,
    retry_config: &RetryConfig,
) -> Result<grammers_client::peer::User> {
    let mut attempt = 0;

    loop {
        attempt += 1;
        info!(attempt, "第 {} 次尝试登录 Telegram", attempt);

        match client.bot_sign_in(&credentials.bot_token, &credentials.api_hash).await {
            Ok(user) => {
                return Ok(user);
            }
            Err(err) => {
                // 获取延迟时间（后续保持最后一个值）
                let delay_ms = if attempt - 1 < retry_config.delays.len() {
                    retry_config.delays[attempt - 1]
                } else {
                    retry_config.delays[retry_config.delays.len() - 1]
                };

                warn!(
                    attempt,
                    delay_ms,
                    error = %err,
                    "登录失败，将在 {} 毫秒后重试",
                    delay_ms
                );

                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
        }
    }
}

/// 运行到 `shutdown` 完成。
///
/// 生命周期是显式的：没有原版那种 import 期副作用，
/// 连接、登录、更新循环、退出都在一个函数里可见。
pub async fn run(
    state: Arc<AppState>,
    registry: Registry,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let credentials = BotCredentials::from_config(&state.config().bot)?;
    info!(
        api_id = credentials.api_id,
        token = %credentials.redacted_token(),
        "正在连接 Telegram"
    );

    let retry_config = RetryConfig::default();

    let session = Arc::new(MemorySession::default());
    let pool = SenderPool::with_configuration(
        Arc::clone(&session),
        credentials.api_id,
        connection_params(&state.config()),
    );
    let SenderPool {
        runner,
        handle,
        updates,
    } = pool;

    let runner_task: JoinHandle<()> = tokio::spawn(async move { runner.run().await });
    let client = Client::new(handle);

    let me = bot_sign_in_with_retry(&client, &credentials, &retry_config).await?;

    let bot_id = me.id().bare_id().unwrap_or_default();
    let username = me.username().map(str::to_string).unwrap_or_else(|| me.full_name());
    info!(bot_id, username = %username, "登录成功");
    // 邀请深链需要 bot 自己的用户名（原版 `app.me.username`）。
    let mut bot_usernames: Vec<String> = me.username().map(str::to_owned).into_iter().collect();
    if let tl::enums::User::User(user) = &me.raw {
        for tl::enums::Username::Username(alias) in user.usernames.iter().flatten() {
            if alias.active
                && !bot_usernames
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&alias.username))
            {
                bot_usernames.push(alias.username.clone());
            }
        }
    }
    state.set_bot_username(bot_usernames.first().cloned().unwrap_or_default());
    let bot_usernames: Arc<[String]> = bot_usernames.into();
    state.set_bot_usernames(Arc::clone(&bot_usernames));
    // 「群组里回复 bot 的消息」需要 bot 自己的 id。
    state.set_bot_id(bot_id);

    // 任务执行器（MS-03/04）：`/test` `/speed` 等指令经它真实执行。
    let connection_registry = std::sync::Arc::new(crate::miaospeed::ConnectionRegistry::new());
    crate::miaospeed::executor::install_task_executor(
        &state,
        std::sync::Arc::clone(&connection_registry),
        Some(client.clone()),
    );

    // 三个启动期后台任务（对应原版 `init_bot.py::main` 里的 `BACKGROUND_TASKS.create(...)`）：
    // 同步自定义指令到 TG、记录一次连接延迟、拉取订阅黑名单。都是一次性任务。
    let background = crate::background::BackgroundTaskManager::new();
    {
        let job_client = client.clone();
        let job_config = state.config();
        let job_lang = state.language();
        background.create(Some("sync-bot-commands"), async move {
            crate::background_tasks::sync_bot_commands(&job_client, &job_config, &job_lang).await;
        });
    }
    {
        let job_client = client.clone();
        background.create(Some("report-connection-latency"), async move {
            crate::background_tasks::log_latency(&job_client).await;
        });
    }
    {
        let job_config = state.config();
        let job_lang = state.language();
        background.create(Some("init-sub-blacklist"), async move {
            crate::background_tasks::init_sub_blacklist(&job_config, &job_lang).await;
        });
    }

    {
        let state = Arc::clone(&state);
        background.create(Some("runtime-maintenance"), async move {
            let mut cleanup = tokio::time::interval(std::time::Duration::from_secs(30));
            let mut report = tokio::time::interval(std::time::Duration::from_secs(60));
            cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            report.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cleanup.tick() => {
                        crate::cache::cleanup_subscription_cache(state.config().bot.cacheTime,
                            crate::miaospeed::task_types::now_secs());
                    }
                    _ = report.tick() => {
                        let usage = crate::ops::ProcessUsage::sample();
                        let hub = state.cron_hub();
                        let (edit_pending, edit_dropped) = hub.edit_queue.stats();
                        let (delete_pending, delete_dropped) = hub.delete_queue.stats();
                        tracing::info!(active_tests = usage.chat + usage.guest, chat = usage.chat,
                            guest = usage.guest, backend_runs = usage.backend, rss_bytes = usage.rss,
                            peak_rss_bytes = usage.peak_rss, cpu_time_seconds = usage.cpu_time.map(|cpu| cpu.as_secs_f64()),
                            edit_pending, edit_dropped, delete_pending, delete_dropped,
                            reverse_buffered_bytes = koipy_core::miaospeed::reverse_pool::buffered_bytes(),
                            "Bot runtime usage");
                    }
                }
            }
        });
    }

    // cron 循环（TG-05 消息生命周期：自动删除/编辑/实时进度）。
    // ops 实例同时被更新循环用来登记 chat → PeerRef（缓存共享）。
    let tg_ops = ops::TelegramOps::new(client.clone(), resolve_parse_mode(&state.config()));
    let cron_task = ops::spawn_cron_loop(tg_ops.clone(), Arc::clone(&state));

    // 过滤器链状态：私聊限流（原版 LAST_MSG_TIME）+ 可插拔 license gate。
    let mut flood_limiter = FloodLimiter::new();
    let license_gate = PermissiveGate::new();

    let mut stream = client
        .stream_updates(updates, UpdatesConfiguration { catch_up: false })
        .await
        .map_err(|e| Error::UpdateStream(e.to_string()))?;

    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            () = &mut shutdown => {
                info!("收到退出信号，正在停止更新循环");
                break Ok(());
            }
                    update = stream.next() => {
                match update {
                    Ok(update) => {
                        match handle_update(
                            &client,
                            &tg_ops,
                            &state,
                            &registry,
                            &bot_usernames,
                            &mut flood_limiter,
                            &license_gate,
                            update,
                        )
                        .await
                        {
                            Ok(true) => {
                                info!("收到进程退出指令，正在停止更新循环");
                                break Ok(());
                            }
                            Ok(false) => {}
                            Err(err) => {
                                error!(error = %err, "处理更新失败");
                            }
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "更新流读取失败，继续等待下一条");
                    }
                }
            }
        }
    };

    cron_task.abort();
    runner_task.abort();
    background.cancel_all().await;
    result
}

/// 处理一条更新。返回 `Ok(true)` 表示指令要求退出进程（`/killme` `/restart`）。
#[allow(clippy::too_many_arguments)]
async fn handle_update(
    client: &Client,
    tg_ops: &ops::TelegramOps,
    state: &Arc<AppState>,
    registry: &Registry,
    bot_usernames: &[String],
    flood_limiter: &mut FloodLimiter,
    license_gate: &PermissiveGate,
    update: Update,
) -> Result<bool> {
    match update {
        Update::NewMessage(message) => {
            if message.outgoing() {
                return Ok(false);
            }
            // 登记 chat → PeerRef，供 cron 的编辑/删除按 chat_id 使用。
            tg_ops.learn_peer(&message).await;
            let mut context = context_from_message(&message);
            let config = state.config();
            let mut reply_for_task = None;
            // 被回复消息的上下文（原版 pyrogram 自带 `reply_to_message`）：
            // grammers 要一次 `get_reply()` RPC，只对「指令 + 带回复」的消息预取。
            if context.reply_to_message_id.is_some()
                && context.text.trim_start().starts_with('/')
                && let Ok(Some(reply)) = message.get_reply().await
            {
                context.reply_to_sender_id = reply.sender_id().and_then(|id: PeerId| id.bare_id());
                context.replies_to_bot =
                    context.reply_to_sender_id.is_some() && context.reply_to_sender_id == state.bot_id();
                let text = reply.text().to_string();
                if !text.is_empty() {
                    context.reply_text = Some(text);
                }
                reply_for_task = Some(reply);
            }

            // 原版全局 `app.parse_mode`（默认 MARKDOWN）：所有回复都按它解析。
            let parse_mode = resolve_parse_mode(&config);

            // 管理员上传配置文件（对应原版 `reload_from_webapi`）：
            // 校验后替换内存配置，由「确认重载」按钮落盘。
            if context.text.trim_start().starts_with("#koipy_config_update")
                && context
                    .sender_id
                    .is_some_and(|id| crate::filters::is_admin_actor(&config.admin, id, None))
            {
                let lang = |key: &str, fallback: &str| state.language().get_or(key, fallback).to_string();
                let status = message
                    .reply(InputMessage::new().text(lang("reload6", "正在校验配置…")))
                    .await;
                let outcome = match download_message_bytes(client, &message, "config-update").await {
                    Some(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => koipy_core::config::model::KoiConfig::from_yaml_str_named(&text, "上传的配置")
                            .map(|next| state.replace_config(next))
                            .map_err(|error| error.to_string()),
                        Err(error) => Err(error.to_string()),
                    },
                    None => Err("无法读取上传的配置文件".to_string()),
                };
                if let Ok(status) = status {
                    let ok = outcome.is_ok();
                    let body = if ok {
                        format!("{}\n", lang("reload_ok2", "配置校验通过"))
                    } else {
                        format!("{}:\n{}", lang("fail", "❌失败"), outcome.err().unwrap_or_default())
                    };
                    let mut input = InputMessage::new().text(body);
                    if ok {
                        let board = vec![vec![crate::query::InlineButton::localized(
                            &lang("b_reload_conf", "🔄重载配置"),
                            crate::query::Api::CFG_RELOAD_PAGE,
                        )]];
                        input = input.reply_markup(ops::markup_from_buttons(&board));
                    }
                    let _ = status.edit(input).await;
                }
                return Ok(false);
            }

            // 邀请等待：被邀请方这条消息要交给 `invite_pass` 的等待队列
            // （原版 `get_url_from_invite` 是一个独立的 message handler，
            // 在普通指令分发之前把消息截走）。
            if context.chat_kind == ChatKind::Private && invite::invite_waiting_for(context.chat_id) {
                // 只接受文档；文件名作为订阅来源名，超限直接拒绝。
                let mut document = None;
                if let Some(grammers_client::media::Media::Document(media)) = message.media()
                    && is_plain_document(&media)
                {
                    if media.size().is_some_and(|size| size as i64 > SUB_SIZE_LIMIT) {
                        let body = state
                            .language()
                            .get_or("file_too_large", "❌ 文件过大，请上传小于10MB的文件")
                            .to_string();
                        send_reply(client, &message, body, Format::Plain, parse_mode).await?;
                        return Ok(false);
                    }
                    let name = media.name().unwrap_or("subscription.yaml").to_string();
                    match download_message_bytes(client, &message, "invite").await {
                        Some(bytes) => document = Some(invite::InviteDocument { name, bytes }),
                        None => {
                            let body = state
                                .language()
                                .get_or("subget_err", "❌获取订阅失败，出错域名:")
                                .to_string();
                            send_reply(client, &message, body, Format::Plain, parse_mode).await?;
                            return Ok(false);
                        }
                    }
                }
                match invite::deliver_invite_input(state, context.chat_id, &context.text, document) {
                    invite::InviteDelivery::Delivered => return Ok(false),
                    invite::InviteDelivery::Reply(key) => {
                        let body = state.language().get_or(key, "").to_string();
                        send_reply(client, &message, body, Format::Plain, parse_mode).await?;
                        return Ok(false);
                    }
                    invite::InviteDelivery::NotInvite => {}
                }
            }

            // born（对应原版 `loader.py` 中 group=-100 的 `waiting_born`，先于一切其它
            // handler）：admin 为空时，首条私聊消息的发送者被写为管理员并重启进程。
            if context.chat_kind == ChatKind::Private && crate::command::impls::born::born_armed(&config) {
                let mut shutdown = false;
                for action in crate::command::impls::born::born(&context, state) {
                    match action {
                        Action::Shutdown { text, restart: _ } => {
                            if let Some((text, format)) = text {
                                send_reply(client, &message, text, format, parse_mode).await?;
                            }
                            shutdown = true;
                        }
                        reply => send_action(tg_ops, state, client, &message, reply).await?,
                    }
                }
                if shutdown {
                    return Ok(true);
                }
            }

            // 「等待用户输入」的通道（对应原版 `receiver`）：配置浏览的「修改配置」
            // 发出提示后，该会话的下一条消息直接投递给它，不再按指令处理。
            if state.deliver_pending_input(context.chat_id, context.text.clone()) {
                debug!(chat_id = context.chat_id, "消息已投递给等待中的输入通道");
                return Ok(false);
            }

            let language = state.language();
            let env = DispatchEnv {
                bot_usernames,
                config: &config,
                language: &language,
                license_gate,
            };

            match command::decide(&context, &env, registry, flood_limiter) {
                Decision::Handle { invocation, handler } => {
                    debug!(
                        command = %invocation.name,
                        chat_id = context.chat_id,
                        "命中指令"
                    );
                    if is_task_handler(&invocation.name, &config)
                        && !invocation.name.starts_with("invite")
                        && let Some(reply) = reply_for_task.as_ref()
                    {
                        cache_reply_subdoc(client, state, &context, &message, reply).await;
                    }
                    // 回复消息 URL 兜底（原版 `task.py::process` 的 `guess_text(message)`）：
                    // 任务类指令且没有位置参数时，取被回复消息的文本作为订阅地址来源。
                    //
                    // 「是不是任务类」要在**配置动态清单**里判，不能只看内置清单：
                    // 配置里 `rule: ping` 新建的 `/ping` 同样走 task_stub、同样吃 guess_text。
                    if needs_reply_text(&invocation.name, &config)
                        && invocation.args.is_empty()
                        && context.reply_to_message_id.is_some()
                        && context.reply_text.is_none()
                    {
                        context.reply_text = fetch_reply_text(&message).await;
                    }
                    let mut shutdown = false;
                    for action in handler(&context, state) {
                        match action {
                            Action::Shutdown { text, restart: _ } => {
                                if let Some((text, format)) = text {
                                    send_reply(client, &message, text, format, parse_mode).await?;
                                }
                                shutdown = true;
                            }
                            reply => send_action(tg_ops, state, client, &message, reply).await?,
                        }
                    }
                    return Ok(shutdown);
                }
                Decision::Deny { reason, reply } => {
                    debug!(?reason, chat_id = context.chat_id, "过滤器拒绝");
                    // 原版这条提示 10 秒后自动删除（message_delete_queue）。
                    send_action(tg_ops, state, client, &message, Action::ephemeral(reply, 10)).await?;
                }
                Decision::Ignore(reason) => {
                    // `miaospeed://` 深链（对应原版 `loader.py` group=Admin 的 `parse_scheme`）。
                    // 该消息不是 `/指令`（`decide` 报 NotACommand），只有管理员可用。
                    if matches!(reason, IgnoreReason::NotACommand)
                        && crate::command::impls::schemes::is_scheme_message(&context.text)
                        && crate::filters::is_admin_actor(
                            &config.admin,
                            context.sender_id.unwrap_or(-1),
                            context.sender_username.as_deref(),
                        )
                    {
                        for action in crate::command::impls::schemes::parse_scheme(&context, state) {
                            send_action(tg_ops, state, client, &message, action).await?;
                        }
                        return Ok(false);
                    }
                    if !matches!(reason, IgnoreReason::NotACommand | IgnoreReason::FloodLimited) {
                        debug!(?reason, chat_id = context.chat_id, "忽略消息");
                    }
                }
            }
        }
        // guest 查询：grammers 0.12 已把 updateBotGuestChatQuery 单独映射为
        // `Update::GuestChatQuery`；`Raw` 分支只作旧版本兜底。
        Update::GuestChatQuery(query) => {
            let job_client = client.clone();
            let job_state = Arc::clone(state);
            let input = crate::telegram::guest::GuestQueryInput {
                query_id: query.query_id(),
                message: query.message.raw.clone(),
                reference_messages: query.reference_messages.iter().map(|m| m.raw.clone()).collect(),
            };
            tokio::spawn(async move {
                crate::telegram::guest::handle_guest_query(job_client, job_state, input).await;
            });
        }
        Update::Raw(raw) => {
            if let tl::enums::Update::BotGuestChatQuery(query) = raw.raw {
                let job_client = client.clone();
                let job_state = Arc::clone(state);
                let input = crate::telegram::guest::GuestQueryInput {
                    query_id: query.query_id,
                    message: query.message,
                    reference_messages: query.reference_messages.unwrap_or_default(),
                };
                tokio::spawn(async move {
                    crate::telegram::guest::handle_guest_query(job_client, job_state, input).await;
                });
            }
        }
        Update::CallbackQuery(query) => {
            // callback 执行 + 应答（避免客户端转圈）都在 callback 模块完成。
            callback::handle_callback(client, state, query).await?;
        }
        other => {
            debug!(kind = ?std::mem::discriminant(&other), "未处理的更新类型");
        }
    }
    Ok(false)
}

/// 由 grammers 消息构造 [`MessageContext`]（更新循环与任务 job 共用）。
/// 下载消息媒体到内存（grammers 只写文件，落临时文件再读回）。
async fn download_message_bytes(
    client: &Client,
    message: &grammers_client::message::Message,
    tag: &str,
) -> Option<Vec<u8>> {
    let media = message.media()?;
    download_media_bytes(client, &media, tag, message.id()).await
}

async fn download_media_bytes(
    client: &Client,
    media: &grammers_client::media::Media,
    tag: &str,
    message_id: i32,
) -> Option<Vec<u8>> {
    let path = std::env::temp_dir().join(format!("koipy-{tag}-{message_id}-{}.bin", next_random_id()));
    let download = tokio::time::timeout(std::time::Duration::from_secs(60), client.download_media(media, &path)).await;
    let result = match download {
        Ok(Ok(())) => std::fs::read(&path).ok(),
        Ok(Err(error)) => {
            warn!(%error, "Telegram media download failed");
            None
        }
        Err(error) => {
            warn!(%error, "Telegram media download timed out");
            None
        }
    };
    let _ = std::fs::remove_file(&path);
    result
}

/// 仅接受普通文档（pyrogram `message.document` 不含音视频/贴纸）。
fn is_plain_document(media: &grammers_client::media::Document) -> bool {
    let Some(tl::enums::Document::Document(document)) = &media.raw.document else {
        return false;
    };
    !document.attributes.iter().any(|attr| {
        matches!(
            attr,
            tl::enums::DocumentAttribute::Audio(_)
                | tl::enums::DocumentAttribute::Video(_)
                | tl::enums::DocumentAttribute::Sticker(_)
                | tl::enums::DocumentAttribute::CustomEmoji(_)
                | tl::enums::DocumentAttribute::Animated
        )
    })
}

/// 回复文档缓存键用的消息 id：始终以指令消息的 reply_to 为准。
fn reply_doc_message_id(context_reply_id: Option<i32>, fetched_reply_id: i32) -> i32 {
    context_reply_id.unwrap_or(fetched_reply_id)
}

/// 缓存任务回复里的订阅文档，供请求构造与执行期复用。
///
/// 文档 id 必须按**指令消息里的 `reply_to_message_id`** 登记：`get_reply()`
/// 取回的 `reply.id()` 在引用/topic 场景下不一定等于该字段，而构造请求时
/// 用的是后者。缓存正文也只在下载成功后写入，避免留下 None 的 `tg://` 来源。
async fn cache_reply_subdoc(
    client: &Client,
    state: &Arc<AppState>,
    context: &MessageContext,
    command_message: &grammers_client::message::Message,
    reply: &grammers_client::message::Message,
) {
    let Some(grammers_client::media::Media::Document(media)) = reply.media() else {
        debug!(reply_id = reply.id(), "回复消息没有文档媒体，跳过订阅缓存");
        return;
    };
    let Some(tl::enums::Document::Document(document)) = &media.raw.document else {
        debug!(reply_id = reply.id(), "回复消息的文档为空，跳过订阅缓存");
        return;
    };
    let document_id = document.id;
    let lang = state.language();

    if document.size > SUB_SIZE_LIMIT {
        warn!(reply_id = reply.id(), document_id, "回复文档超过 10MB");
        let text = lang
            .get_or("file_too_large", "❌ 文件过大，请上传小于10MB的文件")
            .to_string();
        let _ = command_message.reply(InputMessage::new().text(text)).await;
        return;
    }

    let subget_err = || lang.get_or("subget_err", "❌获取订阅失败，出错域名:").to_string();
    let Some(bytes) = download_message_bytes(client, reply, "subdoc").await else {
        warn!(reply_id = reply.id(), document_id, "回复文档下载失败");
        let _ = command_message.reply(InputMessage::new().text(subget_err())).await;
        return;
    };
    if bytes.is_empty() {
        warn!(reply_id = reply.id(), document_id, "回复文档下载为空");
        let _ = command_message.reply(InputMessage::new().text(subget_err())).await;
        return;
    }

    let raw = String::from_utf8_lossy(&bytes).to_string();
    crate::cache::store_reply_document(
        context.chat_id,
        reply_doc_message_id(context.reply_to_message_id, reply.id()),
        document_id,
    );
    crate::cache::store_sub_raw(
        &format!("tg://{document_id}"),
        &raw,
        crate::miaospeed::task_types::now_secs(),
    );
    debug!(reply_id = reply.id(), document_id, "回复文档订阅已缓存");
}

/// 发送者展示名：姓名 → `@username` → UID。
pub(crate) async fn resolve_sender_display(
    client: &Client,
    message: &grammers_client::message::Message,
    fallback_uid: i64,
) -> String {
    if let Some(peer) = message.sender() {
        return peer_display_name(peer, fallback_uid);
    }
    if let Ok(Some(peer_ref)) = message.sender_ref().await
        && let Ok(peer) = client.resolve_peer(peer_ref).await
    {
        return peer_display_name(&peer, fallback_uid);
    }
    fallback_uid.to_string()
}

fn peer_display_name(peer: &grammers_client::peer::Peer, fallback_uid: i64) -> String {
    let name = match peer {
        grammers_client::peer::Peer::User(user) => Some(user.full_name()),
        _ => peer.name().map(str::to_string),
    };
    format_sender_display(name.as_deref(), peer.username(), fallback_uid)
}

fn format_sender_display(name: Option<&str>, username: Option<&str>, fallback_uid: i64) -> String {
    if let Some(name) = name.map(str::trim).filter(|value| !value.is_empty()) {
        return name.to_string();
    }
    if let Some(username) = username.map(str::trim).filter(|value| !value.is_empty()) {
        return format!("@{username}");
    }
    fallback_uid.to_string()
}

fn context_from_message(message: &grammers_client::message::Message) -> MessageContext {
    let chat_kind = match message.peer_id().kind() {
        PeerKind::User => ChatKind::Private,
        PeerKind::Chat => ChatKind::Group,
        PeerKind::Channel => ChatKind::Channel,
    };
    MessageContext {
        chat_id: message.peer_id().bot_api_dialog_id_unchecked(),
        sender_id: message.sender_id().and_then(|id: PeerId| id.bare_id()),
        // grammers 离线拿不到 sender 的 username（需要 peer 缓存/网络请求），
        // 暂传 None；按 ID 的授权不受影响，按用户名的授权暂不生效。
        sender_username: None,
        message_id: message.id(),
        text: message.text().to_string(),
        chat_kind,
        reply_to_message_id: message.reply_to_message_id(),
        // 以下三项由 `handle_update` 用一次 `get_reply()` RPC 回填（见该函数）。
        reply_to_sender_id: None,
        replies_to_bot: false,
        // 被回复消息的文本：默认不预取（`get_reply` 是一次 RPC），
        // 只在任务类指令缺位置参数时按需填充（见 `handle_update`）。
        reply_text: None,
    }
}

/// 提取消息所在话题 ID（对应 pyrogram `message_thread_id`）。
pub(crate) fn message_topic_id(message: &grammers_client::message::Message) -> Option<i32> {
    let tl::enums::Message::Message(raw) = &message.raw else {
        return None;
    };
    topic_id_from_header(raw.reply_to.as_ref())
}

/// 从 reply 头取话题 ID（`forum_topic` 才有意义）。
fn topic_id_from_header(reply: Option<&tl::enums::MessageReplyHeader>) -> Option<i32> {
    let Some(tl::enums::MessageReplyHeader::Header(header)) = reply else {
        return None;
    };
    if !header.forum_topic {
        return None;
    }
    header.reply_to_top_id.or(header.reply_to_msg_id).or(Some(1))
}

/// 是否任务类指令（原版 `TASK_HANDLER_LIST`，即按配置动态增删后的清单）。
///
/// 注意不能用内置常量 `TASK_HANDLERS`：配置里 `rule: ping` 新建的 `/ping`
/// 也走同一个 `task_handler`（见 `command::decide`），同样算任务类。
fn is_task_handler(name: &str, config: &koipy_core::config::KoiConfig) -> bool {
    crate::command::impls::task_handler_list(config).contains(name)
}

/// 按 chat_id 判定会话类型（hook 上下文等无 Message 的场景）。
pub(crate) fn chat_kind_of(chat_id: i64) -> ChatKind {
    match PeerId::from_bot_api_dialog_id(chat_id).map(|peer| peer.kind()) {
        Some(PeerKind::User) => ChatKind::Private,
        Some(PeerKind::Chat) => ChatKind::Group,
        Some(PeerKind::Channel) | None => ChatKind::Channel,
    }
}

/// 需要「被回复消息文本」兜底的指令：任务类 + `/re`
/// （原版 `repeat.py` 同样直接读 `message.reply_to_message`）。
fn needs_reply_text(name: &str, config: &koipy_core::config::KoiConfig) -> bool {
    is_task_handler(name, config) || name == "re"
}

/// 取被回复消息的文本（对应原版 `guess_text` 的 `msg.reply_to_message.text` 分支）。
///
/// grammers 不会像 pyrogram 那样预填 `reply_to_message`，需要显式 `get_reply()`
/// 发一次 RPC；因此只在确实需要（任务类指令且无位置参数）时调用。
async fn fetch_reply_text(message: &grammers_client::message::Message) -> Option<String> {
    match message.get_reply().await {
        Ok(Some(reply)) => {
            let text = reply.text().to_string();
            if text.is_empty() { None } else { Some(text) }
        }
        Ok(None) => None,
        Err(err) => {
            debug!(error = %err, "读取被回复消息失败");
            None
        }
    }
}

/// 对应 pyrogram `enums.ParseMode`（`AutoName`，成员值 = 成员名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseMode {
    /// Markdown + HTML 混合（原版 `ParseMode.DEFAULT`）。
    Default,
    /// 仅 Markdown（**koipy 的默认**，`strict=True`）。
    Markdown,
    /// 仅 HTML。
    Html,
    /// 不解析。
    Disabled,
}

/// 对应 `Init.init_parse_mode()`：默认 `MARKDOWN`；`CONFIG.bot.parseMode` 命中枚举名时覆盖，
/// 否则回落 `ParseMode.DEFAULT`（原版 `getattr(ParseMode, value, ParseMode.DEFAULT)`）。
pub fn resolve_parse_mode(config: &koipy_core::config::KoiConfig) -> ParseMode {
    let raw = config.bot.parseMode.as_deref().unwrap_or("");
    if raw.is_empty() {
        return ParseMode::Markdown;
    }
    match raw {
        "DEFAULT" => ParseMode::Default,
        "MARKDOWN" => ParseMode::Markdown,
        "HTML" => ParseMode::Html,
        "DISABLED" => ParseMode::Disabled,
        _ => ParseMode::Default,
    }
}

/// 中性实体 → grammers 的 `tl::enums::MessageEntity`。
pub(crate) fn to_tl_entities(
    entities: &[koipy_core::localization::TextEntity],
) -> Vec<grammers_client::tl::enums::MessageEntity> {
    use grammers_client::tl;
    use koipy_core::localization::EntityKind;

    entities
        .iter()
        .map(|entity| {
            let offset = entity.offset as i32;
            let length = entity.length as i32;
            match &entity.kind {
                EntityKind::Bold => tl::types::MessageEntityBold { offset, length }.into(),
                EntityKind::Italic => tl::types::MessageEntityItalic { offset, length }.into(),
                EntityKind::Underline => tl::types::MessageEntityUnderline { offset, length }.into(),
                EntityKind::Strike => tl::types::MessageEntityStrike { offset, length }.into(),
                EntityKind::Spoiler => tl::types::MessageEntitySpoiler { offset, length }.into(),
                EntityKind::Code => tl::types::MessageEntityCode { offset, length }.into(),
                EntityKind::Pre { language } => tl::types::MessageEntityPre {
                    offset,
                    length,
                    language: language.clone(),
                }
                .into(),
                EntityKind::Blockquote { collapsed } => tl::types::MessageEntityBlockquote {
                    collapsed: *collapsed,
                    offset,
                    length,
                }
                .into(),
                EntityKind::TextUrl { url } => tl::types::MessageEntityTextUrl {
                    offset,
                    length,
                    url: url.clone(),
                }
                .into(),
                EntityKind::MentionName { user_id } => tl::types::MessageEntityMentionName {
                    offset,
                    length,
                    user_id: *user_id,
                }
                .into(),
            }
        })
        .collect()
}

/// 按解析模式把纯文本转成「文本 + 实体」（对应原版 `Parser.parse(text, app.parse_mode)`）。
///
/// **发消息和编辑消息、以及图片/文件的 caption 都要走这里** —— 原版 `app.parse_mode`
/// 是全局的，`edit_text` / caption 同样会被解析（进度条里的 `` `N` ``、`` [`==`] ``
/// 就是靠这一步变成等宽的）。
pub(crate) fn parse_plain(text: &str, mode: ParseMode) -> (String, Vec<grammers_client::tl::enums::MessageEntity>) {
    match mode {
        ParseMode::Disabled => (text.trim().to_string(), Vec::new()),
        // HTML 模式交给 grammers 自带的 HTML 解析器（与 pyrogram 的 HTML 解析器实现不同，
        // 但语义一致；koipy 默认不用这个模式）。
        ParseMode::Html => grammers_client::parsers::parse_html_message(text.trim()),
        ParseMode::Markdown | ParseMode::Default => {
            let strict = mode == ParseMode::Markdown;
            let (plain, entities) = koipy_core::localization::parse_markdown(text, strict);
            (plain, to_tl_entities(&entities))
        }
    }
}

/// 按解析模式构造 `InputMessage`。
///
/// `Format::Plain` 是「没显式指定格式」的默认路径 —— 原版全局 `app.parse_mode` 就作用在这里。
fn build_input(text: &str, format: Format, mode: ParseMode) -> InputMessage {
    match format {
        Format::Html => InputMessage::new().html(text),
        Format::Markdown => InputMessage::new().markdown(text),
        Format::Plain => {
            let (plain, entities) = parse_plain(text, mode);
            InputMessage::new().text(plain).fmt_entities(entities)
        }
    }
}

/// 构造一条 rich message 的 `messages.sendMessage` 请求（纯函数，便于离线契约测试）。
///
/// 权威依据：pyrogram 的 `methods/messages/send_rich_message.py` 发的就是
/// `SendMessage(message="", rich_message=InputRichMessageMarkdown(markdown=md))`。
/// grammers 0.10 的 `InputMessage` **没有** `rich_message` 字段
/// （`client/messages.rs` 里每个 `SendMessage` 都写死 `rich_message: None`），
/// 所以只能绕过高层封装直接发 raw TL。本仓库 TL schema 里
/// `messages.sendMessage#fef48f62` 的 `rich_message` 是 `flags.23?InputRichMessage`。
fn rich_send_message(
    peer: tl::enums::InputPeer,
    reply_to_msg_id: i32,
    markdown: &str,
    random_id: i64,
    reply_markup: Option<tl::enums::ReplyMarkup>,
) -> tl::functions::messages::SendMessage {
    tl::functions::messages::SendMessage {
        no_webpage: true,
        silent: false,
        background: false,
        clear_draft: false,
        noforwards: false,
        update_stickersets_order: false,
        invert_media: false,
        allow_paid_floodskip: false,
        peer,
        reply_to: Some(
            tl::types::InputReplyToMessage {
                reply_to_msg_id,
                top_msg_id: None,
                reply_to_peer_id: None,
                quote_text: None,
                quote_entities: None,
                quote_offset: None,
                quote_rich: None,
                monoforum_peer_id: None,
                todo_item_id: None,
                poll_option: None,
            }
            .into(),
        ),
        // pyrogram 的 send_rich_message 明确传空串：正文全在 rich_message 里。
        message: String::new(),
        random_id,
        reply_markup,
        entities: None,
        schedule_date: None,
        schedule_repeat_period: None,
        send_as: None,
        quick_reply_shortcut: None,
        effect: None,
        allow_paid_stars: None,
        suggested_post: None,
        rich_message: Some(
            tl::types::InputRichMessageMarkdown {
                rtl: false,
                // 保留服务端自动识别（@user / #tag / 裸链接等），与 pyrogram 默认一致。
                noautolink: false,
                markdown: markdown.to_string(),
                files: None,
            }
            .into(),
        ),
    }
}

/// 单调递增的 `random_id`，语义对齐 grammers `utils::generate_random_id`
/// （该函数是 `pub(crate)`，外部 crate 不能复用）。
fn next_random_id() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64;
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = last.max(now) + 1;
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(current) => last = current,
        }
    }
}

/// 发一条 rich message；拿不到 peer 或服务端拒收时回退普通文本。
///
/// 兜底是必需的：rich message 需要较新的服务端/客户端层支持，
/// `InputRichMessageMarkdown` 被拒时整条消息会发送失败，
/// 此时用户至少还能看到纯文本版的「关于」信息。
async fn send_rich_reply(
    client: &Client,
    message: &grammers_client::message::Message,
    markdown: &str,
    fallback: &str,
    buttons: &[Vec<crate::query::InlineButton>],
) -> Result<()> {
    let reply_markup = (!buttons.is_empty()).then(|| ops::markup_from_buttons(buttons).raw);
    let peer: Option<tl::enums::InputPeer> = match message.peer_ref().await {
        Ok(Some(peer)) => Some(peer.into()),
        Ok(None) => {
            warn!("rich message 拿不到会话 peer，回退普通文本");
            None
        }
        Err(error) => {
            warn!(error = %error, "rich message 解析会话 peer 失败，回退普通文本");
            None
        }
    };
    let Some(peer) = peer else {
        message
            .reply(InputMessage::new().text(fallback))
            .await
            .map_err(Error::from)?;
        return Ok(());
    };

    let request = rich_send_message(peer, message.id(), markdown, next_random_id(), reply_markup);
    match client.invoke(&request).await {
        Ok(_) => Ok(()),
        Err(error) => {
            warn!(error = %error, "rich message 发送失败，回退普通文本");
            message
                .reply(InputMessage::new().text(fallback))
                .await
                .map_err(Error::from)?;
            Ok(())
        }
    }
}

async fn send_action(
    tg_ops: &ops::TelegramOps,
    state: &Arc<AppState>,
    client: &Client,
    message: &grammers_client::message::Message,
    action: Action,
) -> Result<()> {
    let mode = resolve_parse_mode(&state.config());
    match action {
        // Shutdown 不会走到这里（handle_update 单独处理），防御性忽略。
        Action::Shutdown { .. } => Ok(()),
        // 退出群组/频道（`/leave`）：grammers `delete_dialog` 内部按 peer 类型
        // 走 `channels.LeaveChannel` / `messages.DeleteChatUser`。
        Action::LeaveChat { chat_id } => tg_ops.leave_chat(chat_id).await,
        Action::Reply { text, format } => send_reply(client, message, text, format, mode).await,
        Action::ReplyRich {
            markdown,
            fallback,
            buttons,
        } => send_rich_reply(client, message, &markdown, &fallback, &buttons).await,
        Action::ReplyKeyboard { text, format, buttons } => {
            send_reply_with_markup(client, message, &text, format, Some(&buttons), mode).await?;
            Ok(())
        }
        Action::ReplyEphemeral {
            text,
            format,
            delete_after_secs,
        } => {
            let sent = send_reply_with_markup(client, message, &text, format, None, mode).await?;
            state.cron_hub().delete_queue.put(
                sent.peer_id().bot_api_dialog_id_unchecked(),
                sent.id(),
                delete_after_secs,
                false,
            );
            Ok(())
        }
        Action::SubmitTask { command, args, options } => {
            // 原版 `submit.py::submit_chat` 的顺序：**先**构造 slavereq，再用
            // `_submission_text` + `_submission_keyboard` 发回执 —— 回执从一开始就带
            // 「实时渲染 / 🛑中止测试」键盘，测试期间随时能中止。
            // （此前先发一条没有键盘的「⏳任务已提交」，进度编辑又只在测速项时补
            //   STOP_IKM，于是 ping/topo 任务全程没有中止按钮。）
            let ctx = context_from_message(message);
            let Some(executor) = state.task_executor() else {
                send_reply(
                    client,
                    message,
                    "❌任务执行链路尚未接入".to_string(),
                    Format::Plain,
                    mode,
                )
                .await?;
                return Ok(());
            };
            let plan = match executor.plan(&ctx, state, &command, &args, &options) {
                Ok(plan) => plan,
                Err(text) => {
                    send_reply(client, message, text, Format::Plain, mode).await?;
                    return Ok(());
                }
            };
            let lang = state.language();
            let text = crate::query::submission_text(&lang, &plan.request);
            let buttons = crate::query::submission_keyboard(&lang, &plan.request);
            let input = build_input(&text, Format::Plain, mode).reply_markup(ops::markup_from_buttons(&buttons));
            let sent = message.reply(input).await.map_err(Error::from)?;
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            let job_state = std::sync::Arc::clone(state);
            let job_client = client.clone();
            tokio::spawn(async move {
                crate::miaospeed::job::run_task_job(job_client, job_state, ctx, chat_id, sent.id(), plan).await;
            });
            Ok(())
        }
        Action::SubmitPreparedTask { request } => {
            // 对应原版 `submit_chat`：先发回执（含实时/停止键盘），再异步执行。
            let lang = state.language();
            let text = crate::query::submission_text(&lang, &request);
            let buttons = crate::query::submission_keyboard(&lang, &request);
            let input = build_input(&text, Format::Plain, mode).reply_markup(ops::markup_from_buttons(&buttons));
            let sent = message.reply(input).await.map_err(Error::from)?;
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            let job_state = std::sync::Arc::clone(state);
            let job_client = client.clone();
            let request = *request;
            tokio::spawn(async move {
                crate::telegram::run_selected_task_job(job_client, job_state, chat_id, sent.id(), request).await;
            });
            Ok(())
        }
        Action::InvitePass { params } => {
            // 邀请验证要等被邀请方在 60 秒内发订阅，必须异步执行。
            let job_client = client.clone();
            let job_state = std::sync::Arc::clone(state);
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            let message_id = message.id();
            tokio::spawn(async move {
                crate::telegram::invite::run_invite_pass(job_client, job_state, chat_id, message_id, params).await;
            });
            Ok(())
        }
        Action::InviteStart {
            target_chat_id,
            target_message_id,
            target_user_id,
            owner_id,
            owner_name: _,
        } => {
            // 生成深链键盘 + 建邀请会话（原版 `selector.py::Invite.invite`）。
            let owner_name = resolve_sender_display(client, message, owner_id).await;
            crate::telegram::invite::start_invite(
                client,
                state,
                crate::telegram::invite::InviteTarget {
                    target_chat_id,
                    target_message_id,
                    command_message_id: message.id(),
                    target_user_id,
                    owner_id,
                    owner_name,
                    topic_id: crate::telegram::message_topic_id(message),
                },
            )
            .await?;
            Ok(())
        }
        Action::SendImage {
            data,
            name,
            caption,
            delete_after_secs,
            force_document,
        } => {
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            // 原版 `check.py::send_photo`：按 `requires_document` 的结果先发对应 chat action
            // （照片 → UPLOAD_PHOTO，文件 → UPLOAD_DOCUMENT），再上传。
            let ops = ops::TelegramOps::new(client.clone(), resolve_parse_mode(&state.config()));
            ops.send_chat_action(chat_id, force_document).await?;
            let uploaded = client
                .upload_stream(&mut data.as_slice(), data.len(), name)
                .await
                .map_err(|e| Error::SignIn(format!("图片上传失败: {e}")))?;
            let mut input = grammers_client::message::InputMessage::new();
            if let Some(caption) = &caption {
                // 图片 caption 同样按 `app.parse_mode` 解析。
                let (plain, entities) = parse_plain(caption, mode);
                input = input.text(plain).fmt_entities(entities);
            }
            let input = if force_document {
                input.document(uploaded)
            } else {
                input.photo(uploaded)
            };
            let sent = message.respond(input).await.map_err(Error::from)?;
            if let Some(secs) = delete_after_secs {
                state.cron_hub().delete_queue.put(chat_id, sent.id(), secs, false);
            }
            Ok(())
        }
        Action::SendDocument {
            source,
            caption,
            delete_after_secs,
        } => {
            // /log 以 document 发送；发送完成登记自动删除。
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            let ops = ops::TelegramOps::new(client.clone(), resolve_parse_mode(&state.config()));
            // 原版 `check.py::check_json` 在 `send_document` 之前固定发 UPLOAD_DOCUMENT。
            ops.send_chat_action(chat_id, true).await?;
            let sent = ops.send_document(chat_id, &source, caption.as_deref()).await?;
            if let Some(secs) = delete_after_secs {
                state.cron_hub().delete_queue.put(chat_id, sent.1, secs, false);
            }
            Ok(())
        }
        Action::CheckSlaves(job) => {
            // 原版 `checkslaves.py::check`：先 `await message.reply(lang.ws_info9)` 拿到
            // `botmsg`，再在**独立 task** 里做 ping + 网络测量，最后把 `botmsg` 编辑成
            // 文本结果、或发图后删掉它。这里把耗时的第二段丢到阻塞线程池，更新循环
            // 立刻继续处理下一条消息 —— 否则 `/checkslave` 体检期间其它指令全无响应。
            let notice = state.language().get_or("ws_info9", "").to_string();
            let sent = send_reply_with_markup(client, message, &notice, Format::Plain, None, mode).await?;
            let bot_msg_id = sent.id();
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            let reply_to = message.id();
            let job_state = std::sync::Arc::clone(state);
            let job_ops = ops::TelegramOps::new(client.clone(), mode);
            tokio::spawn(async move {
                // `run_check_job` 全同步（ping 走 block_on、绘图是纯 CPU），必须离开
                // async worker 线程，否则会把 runtime 的 worker 占满。
                let blocking_state = std::sync::Arc::clone(&job_state);
                let blocking_job = job;
                let finished = tokio::task::spawn_blocking(move || {
                    // job 的 `slot` 随闭包结束 drop → 体检名额释放。
                    crate::command::impls::sub::run_check_job(&blocking_state, &blocking_job)
                })
                .await;

                match finished {
                    Ok(actions) => {
                        deliver_check_result(&job_ops, &job_state, chat_id, bot_msg_id, reply_to, actions).await;
                    }
                    Err(error) => {
                        tracing::error!(error = %error, "体检任务异常退出");
                    }
                }
            });
            Ok(())
        }
    }
}

/// 把后台体检的结果落到 TG 上（原版 `check_to_text` 的 `botmsg.edit(alive_text)` /
/// `check_to_image` 末尾的 `check_photo(..., botmsg, ...)`）。
///
/// 与原版一致的收尾：
/// - 文本结果 → 编辑那条「🔍正在检查…」提示消息；
/// - 图片 / JSON → 作为回复发出，然后删掉提示消息；
/// - 退化文本（没有后端）→ 同样编辑提示消息。
async fn deliver_check_result(
    ops: &ops::TelegramOps,
    state: &Arc<AppState>,
    chat_id: i64,
    bot_msg_id: i32,
    reply_to: i32,
    actions: Vec<Action>,
) {
    let mut ops = ops.clone();
    for action in actions {
        let outcome = match action {
            Action::SendImage {
                data,
                name,
                caption,
                delete_after_secs,
                force_document,
            } => {
                // 原版 `check_photo`：先发对应 chat action，再 `send_photo/document`
                // （回复原指令消息），最后删掉提示消息。
                let sent = ops
                    .send_media(chat_id, reply_to, &data, &name, caption.as_deref(), force_document)
                    .await;
                match sent {
                    Ok((_, msg_id)) => {
                        if let Some(secs) = delete_after_secs {
                            state.cron_hub().delete_queue.put(chat_id, msg_id, secs, false);
                        }
                        // 原版 `await botmsg.delete()`，失败也继续（`except ValueError: pass`）。
                        let _ = crate::queue::MessageOps::delete_message(&mut ops, chat_id, bot_msg_id, false).await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::SendDocument {
                source,
                caption,
                delete_after_secs,
            } => {
                let _ = ops.send_chat_action(chat_id, true).await;
                match ops.send_document(chat_id, &source, caption.as_deref()).await {
                    Ok((_, msg_id)) => {
                        if let Some(secs) = delete_after_secs {
                            state.cron_hub().delete_queue.put(chat_id, msg_id, secs, false);
                        }
                        // 原版 `check_json` 里 `mdq.put(botmsg, 1, revoke=True)`。
                        let _ = crate::queue::MessageOps::delete_message(&mut ops, chat_id, bot_msg_id, true).await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::Reply { text, .. } | Action::ReplyEphemeral { text, .. } | Action::ReplyKeyboard { text, .. } => {
                // 文本结果就地编辑提示消息（原版 `await botmsg.edit(alive_text)`）。
                crate::queue::MessageOps::edit_message_text(&mut ops, chat_id, bot_msg_id, &text, None)
                    .await
                    .map_err(|e| crate::Error::SignIn(format!("编辑体检结果失败: {e}")))
            }
            other => {
                tracing::warn!(?other, "体检任务的非预期动作，已忽略");
                Ok(())
            }
        };
        if let Err(error) = outcome {
            tracing::error!(error = %error, "体检结果发送失败");
        }
    }
}

async fn send_reply(
    client: &Client,
    message: &grammers_client::message::Message,
    text: String,
    format: Format,
    mode: ParseMode,
) -> Result<()> {
    send_reply_with_markup(client, message, &text, format, None, mode)
        .await
        .map(drop)
}

async fn send_reply_with_markup(
    _client: &Client,
    message: &grammers_client::message::Message,
    text: &str,
    format: Format,
    buttons: Option<&[Vec<crate::query::InlineButton>]>,
    mode: ParseMode,
) -> Result<grammers_client::message::Message> {
    let mut input = build_input(text, format, mode);
    if let Some(buttons) = buttons {
        input = input.reply_markup(ops::markup_from_buttons(buttons));
    }
    // ⚠️ 必须是 `reply`（真正回复用户那条消息），不能退回 `respond`。
    //
    // 原版用 `message.reply(...)` 发送所有选择器/回执，于是 `call.message.reply_to_message`
    // 就是**用户那条消息**；callback 层用 `gen_key(call.message.reply_to_message)` 反查
    // `ACCEPT_CACHE`，键 = `{chat_id}:{用户消息 id}` —— 与 `task_stub` 写入时用的
    // `gen_key(message)` 一致。
    //
    // 而 grammers 的 `respond()` 是「发到同一个会话、**不回复**」（源码注释明确写了
    // without directly replying to it），消息上不会有 `reply_to`，callback 只能退化用
    // 按钮消息自身的 id 组键 → 与写入键不一致 → `cache_not_found`，按钮点了没反应。
    message.reply(input).await.map_err(Error::from)
}

/// 执行一个**已由选择器构造好**的任务请求（对应原版 `submit.py::_run_chat_task`）。
///
/// 与 [`crate::miaospeed::job::run_task_job`] 的区别：后者从 `command/args/options`
/// 经 `TaskExecutor::plan` 重新构造请求；这里直接吃选择器最终确定的
/// [`TaskRequest`]（含用户勾选的测项、后端、排序），不再重规划。
///
/// 流程与 job 一致：拉订阅 → Clash 清洗 → prepare（过滤/上限/DNS/任务名）→
/// 执行 → 出图（失败退化文本）→ 回传到 `bot_msg_id`。
pub(crate) async fn run_selected_task_job(
    client: Client,
    state: Arc<AppState>,
    chat_id: i64,
    bot_msg_id: i32,
    mut request: crate::miaospeed::task_types::TaskRequest,
) {
    let _active = crate::ops::ActiveWork::Chat.track();
    let mut tg = ops::TelegramOps::new(client, resolve_parse_mode(&state.config()));
    let Some(executor) = state.task_executor() else {
        edit_task_message(&mut tg, chat_id, bot_msg_id, "❌任务执行链路尚未接入").await;
        return;
    };

    // 任务会话登记（对应原版 `submit.py::_create_chat_context` + `track`）：
    // 回执消息坐标 → task_id，供「停止测速」回调反查连接键。守卫析构即注销。
    request.task.botMsgID = Some(bot_msg_id as i64);
    request.task.botMsgChatID = Some(chat_id);
    let _session_guard = crate::cache::register_task_session(&request.task.taskID, chat_id, bot_msg_id as i64);

    let config = state.config();
    let lang = state.language();

    let mut cleaner = match crate::miaospeed::job::load_task_cleaner(&config, &lang, &request).await {
        Ok(cleaner) => cleaner,
        Err(err) => {
            edit_task_message(&mut tg, chat_id, bot_msg_id, &format!("❌订阅获取失败：{err}")).await;
            return;
        }
    };
    let is_invite = request
        .task
        .addons
        .get("is_invite")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let submission = crate::miaospeed::submit::TaskSubmissionService::new(&config, &lang);
    if let Some(err) = submission.prepare_for_execution(&mut request, &mut cleaner, is_invite) {
        edit_task_message(&mut tg, chat_id, bot_msg_id, &err).await;
        return;
    }
    // CB-01：选择器路径没有原始 Message，这里用请求里的任务坐标合成一个最小上下文。
    let hook_ctx = crate::command::MessageContext {
        chat_id,
        message_id: request.task.messageID.unwrap_or(i64::from(bot_msg_id)) as i32,
        sender_id: request.task.creator,
        sender_username: None,
        text: String::new(),
        chat_kind: chat_kind_of(chat_id),
        reply_to_message_id: None,
        reply_to_sender_id: None,
        replies_to_bot: false,
        reply_text: None,
    };
    let hooks = crate::callbacks::HookRunner::new(&config, &lang);
    if let Some(hooks) = &hooks {
        if !hooks
            .on_message(&mut tg, &state, &hook_ctx, &request, chat_id, bot_msg_id)
            .await
        {
            return;
        }
        if !hooks
            .on_pre_send(&mut tg, &state, &hook_ctx, &mut request, chat_id, bot_msg_id)
            .await
        {
            return;
        }
    }
    let invoker = request.task.creator.map(|id| id.to_string()).unwrap_or_default();
    // 对应 `submit.py:184`：把准备就绪的请求按 creator 缓存，供 `/re` 复用。
    if let Some(creator) = request.task.creator {
        crate::cache::store_slave_request(creator, &request);
    }
    let execution = executor.execute(&mut request, koipy_core::VERSION, &invoker).await;
    state.cron_hub().edit_queue.finish_message(chat_id, bot_msg_id).await;
    let mut result = match execution {
        Ok(result) => result,
        Err(err) => {
            tracing::warn!(error = %err, "任务执行失败");
            crate::miaospeed::job::submit_fallback(
                &mut tg,
                &state,
                chat_id,
                bot_msg_id,
                &format!("❌任务执行失败：{err}"),
            )
            .await;
            return;
        }
    };

    if let Some(hooks) = &hooks {
        hooks
            .on_result(&mut tg, &state, &hook_ctx, &request, &mut result, chat_id, bot_msg_id)
            .await;
    }
    let outcome = crate::miaospeed::job::publish_result(&mut tg, &state, &request, &result, chat_id, bot_msg_id).await;
    if outcome.should_delete_task_messages() {
        // 原版 `send_photo_queued`：产物入队后立即删回执；群组里连用户那条指令一起删。
        delete_task_messages(&mut tg, chat_id, bot_msg_id, request.task.messageID).await;
    } else {
        crate::query::clear_realtime_state(chat_id, i64::from(bot_msg_id));
    }
}

/// 对应原版 `check.send_photo_queued` 的收尾：
/// 立即删除回执消息；**非私聊**时连用户那条指令消息一起删（`private_filter` 反向）。
///
/// 回执一删，编辑队列里残留的进度文本会在下一轮 `cron_edit_message` 里因
/// `message_date` 取不到而丢弃 —— 不会再出现「测完了又编辑回进度条」。
pub(crate) async fn delete_task_messages(
    ops: &mut ops::TelegramOps,
    chat_id: i64,
    bot_msg_id: i32,
    user_msg_id: Option<i64>,
) {
    // 任务结束：清掉这条消息的实时渲染开关状态。
    crate::query::clear_realtime_state(chat_id, i64::from(bot_msg_id));
    let _ = ops.delete_message(chat_id, bot_msg_id, true).await;
    let is_private = matches!(
        grammers_client::session::types::PeerId::from_bot_api_dialog_id(chat_id).map(|p| p.kind()),
        Some(grammers_client::session::types::PeerKind::User)
    );
    if !is_private && let Some(user_msg_id) = user_msg_id {
        let _ = ops.delete_message(chat_id, user_msg_id as i32, true).await;
    }
}

async fn edit_task_message(ops: &mut ops::TelegramOps, chat_id: i64, msg_id: i32, text: &str) {
    if let Err(err) = ops.edit_message_text(chat_id, msg_id, text, None).await {
        tracing::warn!(error = %err, "编辑任务消息失败");
    }
}

#[cfg(test)]
mod parse_mode_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use koipy_core::config::KoiConfig;

    /// 原版 `Init.init_parse_mode()`：默认 `MARKDOWN`。
    #[test]
    fn parse_mode_defaults_to_markdown() {
        assert_eq!(resolve_parse_mode(&KoiConfig::default()), ParseMode::Markdown);
    }

    /// `getattr(ParseMode, value, ParseMode.DEFAULT)`：只认枚举名（大写），否则回落 DEFAULT。
    #[test]
    fn parse_mode_honours_enum_names_and_falls_back() {
        let mut config = KoiConfig::default();
        for (raw, expected) in [
            ("MARKDOWN", ParseMode::Markdown),
            ("HTML", ParseMode::Html),
            ("DISABLED", ParseMode::Disabled),
            ("DEFAULT", ParseMode::Default),
            // 小写不是枚举名 → AttributeError → ParseMode.DEFAULT
            ("html", ParseMode::Default),
            ("nonsense", ParseMode::Default),
            // 空串为假值 → 不覆盖默认
            ("", ParseMode::Markdown),
        ] {
            config.bot.parseMode = Some(raw.to_string());
            assert_eq!(resolve_parse_mode(&config), expected, "parseMode={raw:?}");
        }
    }

    /// 中性实体转 grammers TL 实体时偏移量原样保留（UTF-16 口径）。
    #[test]
    fn entities_convert_to_tl_with_offsets() {
        let (text, entities) = koipy_core::localization::parse_markdown("**粗体** 后面", true);
        assert_eq!(text, "粗体 后面");
        let converted = to_tl_entities(&entities);
        assert_eq!(converted.len(), 1);
        match &converted[0] {
            grammers_client::tl::enums::MessageEntity::Bold(bold) => {
                assert_eq!(bold.offset, 0);
                assert_eq!(bold.length, 2);
            }
            other => panic!("应为 Bold，实际 {other:?}"),
        }
    }

    /// 引用块（`**>`…`||`）转成 `Blockquote{collapsed:true}`。    ///
    /// 注意 `||` 必须落在**后续行**：同一行里 `**>` 分支会 `continue`，
    /// 不会再检查行尾的 `||`（原版行为）。
    #[test]
    fn blockquote_converts_to_collapsed_tl_entity() {
        let (_text, entities) = koipy_core::localization::parse_markdown("**>第一行\n第二行||", true);
        let converted = to_tl_entities(&entities);
        match converted.first() {
            Some(grammers_client::tl::enums::MessageEntity::Blockquote(quote)) => {
                assert!(quote.collapsed, "`**>` 应转成可展开引用块");
            }
            other => panic!("应为 Blockquote，实际 {other:?}"),
        }
    }

    /// 进度条文案里的反引号要变成**等宽**（Code）—— 编辑消息同样走解析。
    #[test]
    fn progress_backticks_become_code_entities() {
        use grammers_client::tl::enums::MessageEntity;

        let (text, entities) = parse_plain("🎉队列中的任务数量为: `3`", ParseMode::Markdown);
        assert_eq!(text, "🎉队列中的任务数量为: 3");
        match entities.first() {
            Some(MessageEntity::Code(code)) => {
                assert_eq!(code.length, 1);
                assert_eq!(code.offset, 13, "🎉 占 2 个 UTF-16 码元");
            }
            other => panic!("应为 Code，实际 {other:?}"),
        }

        // 进度条本体 `[`====`]`
        let (bar_text, bar_entities) = parse_plain("[`====`]", ParseMode::Markdown);
        assert_eq!(bar_text, "[====]");
        assert!(
            matches!(bar_entities.first(), Some(MessageEntity::Code(_))),
            "进度条应成等宽"
        );
    }

    /// `ParseMode.DISABLED` 不解析，但照样 strip。
    #[test]
    fn disabled_mode_keeps_backticks() {
        let (text, entities) = parse_plain("  `x`  ", ParseMode::Disabled);
        assert_eq!(text, "`x`");
        assert!(entities.is_empty());
    }

    /// 回执页（`submission_text`）里的进度条是 `` [`  `] `` 形式，
    /// 必须能解析成等宽 —— 这条路径走的是 `callback.rs::parsed_input`。
    #[test]
    fn submission_text_progress_bar_parses_to_code() {
        use grammers_client::tl::enums::MessageEntity;

        let pack = crate::state::builtin_language();
        let request = crate::miaospeed::task_types::TaskRequest::default();
        let text = crate::query::submission_text(&pack, &request);
        assert!(text.contains('`'), "回执页应带反引号进度条，实际: {text}");

        let (_plain, entities) = parse_plain(&text, ParseMode::Markdown);
        assert!(
            entities.iter().any(|e| matches!(e, MessageEntity::Code(_))),
            "回执页进度条应解析成 Code 实体"
        );
    }

    /// rich message 走 raw TL：正文在 `rich_message` 里，`message` 必须为空串，
    /// 且 `reply_to` 指向用户那条消息（不能退化成 `respond` 的「不回复」语义）。
    #[test]
    fn rich_request_uses_markdown_input_and_replies_to_user() {
        let md = "# 标题\n\n- 列表项\n";
        let request = rich_send_message(tl::enums::InputPeer::Empty, 42, md, 1234, None);
        assert!(
            request.message.is_empty(),
            "pyrogram 的 send_rich_message 传 message=\"\""
        );
        assert_eq!(request.random_id, 1234);
        let Some(tl::enums::InputRichMessage::Markdown(input)) = request.rich_message else {
            panic!("必须是 inputRichMessageMarkdown");
        };
        assert_eq!(input.markdown, md);
        assert!(!input.rtl);
        assert!(!input.noautolink, "默认保留服务端自动实体识别");
        assert!(input.files.is_none());
        let Some(tl::enums::InputReplyTo::Message(reply)) = request.reply_to else {
            panic!("必须回复用户消息");
        };
        assert_eq!(reply.reply_to_msg_id, 42);
        assert!(request.entities.is_none(), "rich 正文不生成普通 entities");
    }

    #[test]
    fn rich_random_ids_are_monotonic() {
        let a = next_random_id();
        let b = next_random_id();
        assert!(b > a, "random_id 必须单调递增，避免 Telegram 去重吞消息");
    }

    fn reply_header(
        forum_topic: bool,
        reply_to_msg_id: Option<i32>,
        reply_to_top_id: Option<i32>,
    ) -> tl::enums::MessageReplyHeader {
        tl::enums::MessageReplyHeader::Header(tl::types::MessageReplyHeader {
            reply_to_scheduled: false,
            forum_topic,
            quote: false,
            reply_to_ephemeral: false,
            reply_to_msg_id,
            reply_to_peer_id: None,
            reply_from: None,
            reply_media: None,
            reply_to_top_id,
            quote_text: None,
            quote_entities: None,
            quote_offset: None,
            todo_item_id: None,
            poll_option: None,
            quote_rich: None,
        })
    }

    /// 与 pyrogram 的 `message_thread_id` 推导保持一致。
    #[test]
    fn topic_id_prefers_top_id_then_message_id_then_general() {
        assert_eq!(topic_id_from_header(None), None);
        assert_eq!(topic_id_from_header(Some(&reply_header(false, Some(7), None))), None);
        assert_eq!(
            topic_id_from_header(Some(&reply_header(true, Some(7), Some(42)))),
            Some(42)
        );
        assert_eq!(topic_id_from_header(Some(&reply_header(true, Some(7), None))), Some(7));
        assert_eq!(topic_id_from_header(Some(&reply_header(true, None, None))), Some(1));
    }
}

#[cfg(test)]
mod sender_display_tests {
    use super::format_sender_display;

    #[test]
    fn prefers_name_then_username_then_uid() {
        assert_eq!(format_sender_display(Some("Alice"), Some("alice"), 42), "Alice");
        assert_eq!(format_sender_display(Some("  "), Some("alice"), 42), "@alice");
        assert_eq!(format_sender_display(None, None, 42), "42");
    }
}

#[cfg(test)]
mod reply_doc_tests {
    use super::reply_doc_message_id;

    /// 回复文档 id 必须按指令消息的 reply_to 登记，不能用取回消息的 id。
    #[test]
    fn reply_doc_key_uses_context_reply_id() {
        assert_eq!(reply_doc_message_id(Some(41), 99), 41);
        assert_eq!(reply_doc_message_id(None, 99), 99);
    }
}
