//! Manages guest tasks submitted through Telegram inline queries.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use grammers_client::Client;
use grammers_client::tl;

use crate::command::impls::guest::{GuestCallbackOutcome, GuestSession, GuestTestController};
use crate::command::{ChatKind, MessageContext};
use crate::miaospeed::progress::ProgressSink;
use crate::miaospeed::task_builder::TaskDocument;
use crate::miaospeed::task_types::TaskRequest;
use crate::query::guest_view::{initial_view, stage_view};
use crate::query::router::GuestRoute;
use crate::query::selector::{GuestStage, SelectionCache};
use crate::state::AppState;

/// 内联消息 id（`inputBotInlineMessageID` / `inputBotInlineMessageID64`）。
///
/// guest 更新的应答可能返回任一种：普通会话是 `Id`，频道/部分 guest 会话
/// 返回 `Id64`（多一个 `owner_id`，且 `id` 是 i32）。两者都要能原样回填
/// `EditInlineBotMessage` 与 callback 会话查找，否则表现为「有的账号能翻页、
/// 有的账号点按钮没反应」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineId {
    pub dc_id: i32,
    pub id: i64,
    pub access_hash: i64,
    /// `Some` 表示 TL 变体是 `inputBotInlineMessageID64`。
    pub owner_id: Option<i64>,
}

impl InlineId {
    /// Identifies a guest session by inline message ID.
    pub fn key(&self) -> String {
        match self.owner_id {
            Some(owner_id) => format!("inline64:{}:{}:{}:{}", self.dc_id, owner_id, self.id, self.access_hash),
            None => format!("inline:{}:{}:{}", self.dc_id, self.id, self.access_hash),
        }
    }

    fn to_tl(self) -> tl::enums::InputBotInlineMessageId {
        match self.owner_id {
            Some(owner_id) => tl::enums::InputBotInlineMessageId::Id64(tl::types::InputBotInlineMessageId64 {
                dc_id: self.dc_id,
                owner_id,
                id: self.id as i32,
                access_hash: self.access_hash,
            }),
            None => tl::enums::InputBotInlineMessageId::Id(tl::types::InputBotInlineMessageId {
                dc_id: self.dc_id,
                id: self.id,
                access_hash: self.access_hash,
            }),
        }
    }

    fn from_tl(raw: &tl::enums::InputBotInlineMessageId) -> Option<Self> {
        match raw {
            tl::enums::InputBotInlineMessageId::Id(v) => Some(Self {
                dc_id: v.dc_id,
                id: v.id,
                access_hash: v.access_hash,
                owner_id: None,
            }),
            tl::enums::InputBotInlineMessageId::Id64(v) => Some(Self {
                dc_id: v.dc_id,
                owner_id: Some(v.owner_id),
                id: v.id as i64,
                access_hash: v.access_hash,
            }),
        }
    }
}

/// 一个 guest 会话的全部状态。
#[derive(Debug)]
pub struct GuestTask {
    pub inline_id: InlineId,
    pub task_id: String,
    pub session: GuestSession,
    pub request: TaskRequest,
    /// 是否已经在跑（防止重复执行）。
    pub started: bool,
    /// Message referenced by the guest's reply.
    pub reply_message: Option<tl::types::Message>,
}

/// 进程级 guest 会话表（内联消息 id 的键 → 会话）。
static GUEST_SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Mutex<GuestTask>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn guest_table() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Mutex<GuestTask>>>> {
    GUEST_SESSIONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Maximum number of guest sessions.
const GUEST_SESSION_LIMIT: usize = 256;

fn store_session(task: GuestTask) -> Arc<Mutex<GuestTask>> {
    let key = task.inline_id.key();
    let handle = Arc::new(Mutex::new(task));
    let mut table = guest_table();
    if table.len() >= GUEST_SESSION_LIMIT {
        table.clear();
    }
    table.insert(key, Arc::clone(&handle));
    handle
}

fn lookup_session(inline_id: InlineId) -> Option<Arc<Mutex<GuestTask>>> {
    guest_table().get(&inline_id.key()).cloned()
}

fn drop_session(inline_id: InlineId) {
    guest_table().remove(&inline_id.key());
}

/// 从 `tl::enums::Message` 抽出 `MessageContext`（guest 消息拿不到 grammers 的 `Message` 包装）。
fn context_from_tl_message(message: &tl::enums::Message) -> Option<MessageContext> {
    let tl::enums::Message::Message(m) = message else {
        return None;
    };
    let (chat_id, chat_kind) = match &m.peer_id {
        tl::enums::Peer::User(u) => (u.user_id, ChatKind::Private),
        tl::enums::Peer::Chat(c) => (-c.chat_id, ChatKind::Group),
        tl::enums::Peer::Channel(c) => (c.channel_id, ChatKind::Channel),
    };
    let sender_id = m.from_id.as_ref().map(|peer| match peer {
        tl::enums::Peer::User(u) => u.user_id,
        tl::enums::Peer::Chat(c) => -c.chat_id,
        tl::enums::Peer::Channel(c) => c.channel_id,
    });
    Some(MessageContext {
        chat_id,
        sender_id,
        sender_username: None,
        message_id: m.id,
        text: m.message.clone(),
        chat_kind,
        reply_to_message_id: m.reply_to.as_ref().and_then(|r| match r {
            tl::enums::MessageReplyHeader::Header(h) => h.reply_to_msg_id,
            tl::enums::MessageReplyHeader::MessageReplyStoryHeader(_) => None,
        }),
        reply_to_sender_id: None,
        replies_to_bot: false,
        reply_text: None,
    })
}

/// Parses a guest command for inline execution.
fn parse_for_inline(state: &AppState, text: &str) -> (String, Vec<tl::enums::MessageEntity>) {
    let mode = crate::telegram::resolve_parse_mode(&state.config());
    crate::telegram::parse_plain(text, mode)
}

/// Edits a guest's inline message.
async fn edit_inline(
    client: &Client,
    state: &AppState,
    inline_id: InlineId,
    text: &str,
    buttons: Option<&[Vec<crate::query::InlineButton>]>,
) -> Result<(), String> {
    let reply_markup = buttons.map(|b| crate::telegram::ops::markup_from_buttons(b).raw);
    let (plain, entities) = parse_for_inline(state, text);
    client
        .invoke(&tl::functions::messages::EditInlineBotMessage {
            no_webpage: true,
            invert_media: false,
            id: inline_id.to_tl(),
            message: Some(plain),
            media: None,
            reply_markup,
            entities: Some(entities),
            rich_message: None,
        })
        .await
        .map(|_| ())
        .map_err(|e| format!("编辑内联消息失败: {e}"))
}

/// 应答 guest 查询：回一条 article，返回内联消息 id。
async fn answer_guest_query(
    client: &Client,
    state: &AppState,
    query_id: i64,
    text: &str,
    buttons: Option<&[Vec<crate::query::InlineButton>]>,
    title: &str,
) -> Result<InlineId, String> {
    let reply_markup = buttons.map(|b| crate::telegram::ops::markup_from_buttons(b).raw);
    let (plain, entities) = parse_for_inline(state, text);
    let result = tl::enums::InputBotInlineResult::Result(tl::types::InputBotInlineResult {
        id: "0".to_string(),
        r#type: "article".to_string(),
        title: Some(title.to_string()),
        description: None,
        url: None,
        thumb: None,
        content: None,
        send_message: tl::enums::InputBotInlineMessage::Text(tl::types::InputBotInlineMessageText {
            no_webpage: true,
            invert_media: false,
            message: plain,
            entities: Some(entities),
            reply_markup,
        }),
    });
    let answered: tl::enums::InputBotInlineMessageId = client
        .invoke(&tl::functions::messages::SetBotGuestChatResult { query_id, result })
        .await
        .map_err(|e| format!("应答 guest 查询失败: {e}"))?;
    InlineId::from_tl(&answered).ok_or_else(|| "guest 应答返回了不支持的消息 id 类型".to_string())
}

/// Input used to process a guest query.
#[derive(Debug)]
pub struct GuestQueryInput {
    pub query_id: i64,
    pub message: tl::enums::Message,
    pub reference_messages: Vec<tl::enums::Message>,
}

/// 处理一条 guest 查询（由更新循环调用）。
pub async fn handle_guest_query(client: Client, state: Arc<AppState>, input: GuestQueryInput) {
    let Some(ctx) = context_from_tl_message(&input.message) else {
        tracing::warn!("guest 更新里没有可解析的消息");
        return;
    };
    let config = state.config();
    let lang = state.language();
    let controller = GuestTestController::new(&config, &lang);

    let reply_message = match ctx.reply_to_message_id {
        Some(reply_id) => {
            let from_refs = input.reference_messages.iter().find_map(|raw| match raw {
                tl::enums::Message::Message(m) if m.id == reply_id => Some(m.clone()),
                _ => None,
            });
            match from_refs {
                Some(found) => Some(found),
                None => fetch_guest_reply_message(&client, reply_id).await,
            }
        }
        None => None,
    };
    let (reply_text, reply_doc_id) = reply_message
        .as_ref()
        .map(reply_text_and_document_id)
        .unwrap_or((None, None));
    let document = reply_doc_id.map(|id| TaskDocument {
        file_id: Some(id.to_string()),
        file_unique_id: None,
    });

    let Some(invocation) = controller.parse_invocation(
        Some(&ctx.text),
        &state.bot_usernames(),
        ctx.sender_id,
        reply_text.as_deref(),
        document,
    ) else {
        return;
    };

    let mut request = match controller.build_guest(&invocation) {
        Ok(request) => request,
        Err(err) => {
            let text = err.to_string();
            let _ = answer_guest_query(&client, &state, input.query_id, &text, None, "koipy").await;
            return;
        }
    };

    if crate::command::impls::guest::realtime_requested(&invocation.options, &request) {
        let text = lang.get_or("realtime_guest", "❌内联模式不支持实时渲染").to_string();
        let _ = answer_guest_query(&client, &state, input.query_id, &text, None, "koipy").await;
        return;
    }

    request.snapshot = Some(crate::miaospeed::task_types::TaskConfig(config.clone()));
    request.task.taskID = format!("guest-{}", input.query_id);
    let mut selection = SelectionCache::default();
    let (stage, view) = initial_view(&request, &mut selection, &config, &lang);
    let title = lang.get_or("test", "测试").to_string();
    let inline_id = match answer_guest_query(
        &client,
        &state,
        input.query_id,
        &view.text,
        view.buttons.as_deref(),
        &title,
    )
    .await
    {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(error = %err, "guest 应答失败");
            return;
        }
    };

    let mut session = GuestSession {
        state: if stage == GuestStage::Ready {
            "ready".to_string()
        } else {
            format!("selecting_{}", stage.as_str())
        },
        selection,
    };
    session.selection.request = Some(request.clone());
    let task_id = request.task.taskID.clone();
    store_session(GuestTask {
        inline_id,
        task_id,
        session,
        request,
        started: stage == GuestStage::Ready,
        reply_message,
    });

    if stage == GuestStage::Ready {
        let handle = lookup_session(inline_id);
        if let Some(handle) = handle {
            spawn_execution(client, state, handle).await;
        }
    }
}

/// 处理 guest 内联按钮（`/api/g/...`）。
pub async fn handle_guest_button(
    client: Client,
    state: Arc<AppState>,
    query: &grammers_client::update::CallbackQuery,
    route: GuestRoute,
) -> crate::error::Result<()> {
    let Some(inline_id) = inline_id_of(query) else {
        return Ok(());
    };
    let Some(handle) = lookup_session(inline_id) else {
        let _ = query
            .answer()
            .alert(state.language().get_or("query_not_found", "❌按钮资源已回收~"))
            .send()
            .await;
        return Ok(());
    };
    let (config, owner) = {
        let task = handle.lock().unwrap_or_else(|e| e.into_inner());
        (task.request.config(&state), task.request.task.creator)
    };
    if config.bot.strictMode
        && !crate::filters::message::callback_master_allows(
            &config.user,
            true,
            &config.admin,
            owner,
            query.sender_id().bare_id(),
            query.sender().and_then(|p| p.username()),
        )
    {
        let _ = query
            .answer()
            .alert(crate::filters::message::CALLBACK_DENY_TEXT)
            .send()
            .await;
        return Ok(());
    }
    let lang = state.language();
    let script_options = crate::query::selector::script_names(&config);
    let rule_item = crate::command::impls::guest::builtin_rule_item();
    let is_standard = true;

    let outcome = {
        let mut task = handle.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let GuestTask { session, request, .. } = &mut *task;
        crate::command::impls::guest::handle_guest_callback(
            session,
            &route,
            request,
            &script_options,
            &rule_item,
            &config,
            is_standard,
            &lang,
        )
    };

    match outcome {
        GuestCallbackOutcome::Alert(text) => {
            let _ = query.answer().alert(text).send().await;
        }
        GuestCallbackOutcome::Ack => {
            let _ = query.answer().send().await;
        }
        GuestCallbackOutcome::Cancelled => {
            let text = lang.get_or("b_cancel2", "已取消").to_string();
            let _ = edit_inline(&client, &state, inline_id, &text, None).await;
            let _ = query.answer().send().await;
            drop_session(inline_id);
        }
        GuestCallbackOutcome::Stay(_) | GuestCallbackOutcome::AdvanceTo(_) => {
            let (text, buttons) = {
                let task = handle.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let stage = stage_of(&task.session.state);
                let mut selection = task.session.selection.clone();
                let view = stage_view(stage, &task.request, &mut selection, &config, &lang);
                (view.text, view.buttons)
            };
            let _ = edit_inline(&client, &state, inline_id, &text, buttons.as_deref()).await;
            let _ = query.answer().send().await;
        }
        GuestCallbackOutcome::Ready => {
            // 注意：`std::sync::MutexGuard` 不能跨 await，先取完值再 await。
            let (already_started, site) = {
                let mut task = handle.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let site = task.request.task.site.clone();
                let started = task.started;
                if !started {
                    task.started = true;
                }
                (started, site)
            };
            if already_started {
                let _ = query.answer().send().await;
                return Ok(());
            }
            let text = format!("{}{}{}", lang.get_or("submit", ""), lang.get_or("task_name", ""), site);
            let _ = edit_inline(&client, &state, inline_id, &text, None).await;
            let _ = query.answer().send().await;
            spawn_execution(client, state, handle).await;
        }
    }
    Ok(())
}

fn stage_of(state: &str) -> GuestStage {
    match state.strip_prefix("selecting_") {
        Some("slave") => GuestStage::Slave,
        Some("sort") => GuestStage::Sort,
        Some("script") => GuestStage::Script,
        _ => GuestStage::Ready,
    }
}

/// 从回调里取出内联消息 id（只有 `InlineBotCallbackQuery` 才有）。
fn inline_id_of(query: &grammers_client::update::CallbackQuery) -> Option<InlineId> {
    match &query.raw {
        tl::enums::Update::InlineBotCallbackQuery(q) => InlineId::from_tl(&q.msg_id),
        _ => None,
    }
}

/// 真正执行 guest 任务：解析订阅 → 提交 → 进度/结果都编辑内联消息。
async fn spawn_execution(client: Client, state: Arc<AppState>, handle: Arc<Mutex<GuestTask>>) {
    let (inline_id, mut request, reply_message) = {
        let task = handle.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (task.inline_id, task.request.clone(), task.reply_message.clone())
    };
    let config = request.config(&state);
    let Some(executor) = state.task_executor_for(config.clone()) else {
        let _ = edit_inline(&client, &state, inline_id, "❌任务执行链路尚未接入", None).await;
        return;
    };
    let lang = state.language();

    tokio::spawn(async move {
        let _session = ActiveGuestSession(inline_id);
        let _active = crate::ops::ActiveWork::Guest.track();
        let sub_result = if request.task.url.starts_with("tg://") {
            download_guest_subdoc(&client, reply_message, &lang).await.map(|raw| {
                crate::miaospeed::job::parse_subscription(&raw, config.bot.strictMode, request.runtime.disableSubCvt)
            })
        } else {
            crate::miaospeed::job::load_task_cleaner(&config, &lang, &request).await
        };
        let mut cleaner = match sub_result {
            Ok(cleaner) => cleaner,
            Err(err) => {
                let _ = edit_inline(&client, &state, inline_id, &format!("❌订阅获取失败：{err}"), None).await;
                return;
            }
        };
        // 2) 准备（过滤/排序/测项都在这里落地）。
        let submission = crate::miaospeed::submit::TaskSubmissionService::new(&config, &lang);
        if let Some(err) = submission.prepare_for_execution(&mut request, &mut cleaner, false) {
            let _ = edit_inline(&client, &state, inline_id, &err, None).await;
            return;
        }
        let (sink, progress_worker) = InlineProgressSink::new(client.clone(), Arc::clone(&state), inline_id);
        let invoker = state.default_invoker();
        let execution = executor
            .execute_with_sink(&mut request, koipy_core::VERSION, &invoker, Some(Arc::new(sink)))
            .await;
        progress_worker.stop().await;
        let result = match execution {
            Ok(result) => result,
            Err(err) => {
                let text = format!("{} {err}", lang.get_or("error", "❌发生错误:"));
                let _ = edit_inline(&client, &state, inline_id, &text, None).await;
                return;
            }
        };
        publish_guest_result(&client, &state, inline_id, &request, &result).await;
    });
}

/// Fetches the message referenced by a guest reply.
async fn fetch_guest_reply_message(client: &Client, reply_id: i32) -> Option<tl::types::Message> {
    let result = match client
        .invoke(&tl::functions::messages::GetMessages {
            id: vec![tl::enums::InputMessage::Id(tl::types::InputMessageId { id: reply_id })],
        })
        .await
    {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(error = %error, "guest 回复消息取回失败");
            return None;
        }
    };
    let messages = match result {
        tl::enums::messages::Messages::Messages(m) => m.messages,
        tl::enums::messages::Messages::Slice(m) => m.messages,
        tl::enums::messages::Messages::ChannelMessages(m) => m.messages,
        tl::enums::messages::Messages::NotModified(_) => return None,
    };
    messages.into_iter().find_map(|message| match message {
        tl::enums::Message::Message(m) if m.id == reply_id => Some(m),
        _ => None,
    })
}

/// Extracts reply text and the attached document ID.
fn reply_text_and_document_id(message: &tl::types::Message) -> (Option<String>, Option<i64>) {
    let text = (!message.message.is_empty()).then(|| message.message.clone());
    let document_id = match &message.media {
        Some(tl::enums::MessageMedia::Document(media)) => match &media.document {
            Some(tl::enums::Document::Document(doc)) => Some(doc.id),
            _ => None,
        },
        _ => None,
    };
    (text, document_id)
}

/// Downloads a subscription document for a guest task.
async fn download_guest_subdoc(
    client: &Client,
    reply_message: Option<tl::types::Message>,
    lang: &koipy_core::localization::LanguagePack,
) -> Result<String, String> {
    /// Maximum subscription document size.
    const SUB_SIZE_LIMIT: i64 = 10 * 1024 * 1024;
    let subget_err = || lang.get_or("subget_err", "❌获取订阅失败，出错域名:").to_string();
    let parse_url_err = || {
        lang.get_or("parse_url_err", "❌无法从消息的参数中获取到订阅")
            .to_string()
    };

    let Some(message) = reply_message else {
        return Err(parse_url_err());
    };
    let reply_id = message.id;
    // `load_sub`：`document = reply.document; if document is None → parse_url_err`。
    let Some(tl::enums::MessageMedia::Document(media)) = message.media else {
        return Err(parse_url_err());
    };
    let Some(tl::enums::Document::Document(doc)) = &media.document else {
        return Err(parse_url_err());
    };
    // `download_subdoc`：`file_size > SUB_SIZE_LIMIT → file_too_large`。
    if doc.size > SUB_SIZE_LIMIT {
        return Err(lang
            .get_or("file_too_large", "❌ 文件过大，请上传小于10MB的文件")
            .to_string());
    }
    let media =
        grammers_client::media::Media::from_raw(tl::enums::MessageMedia::Document(media)).ok_or_else(subget_err)?;
    let bytes = super::download_media_bytes(client, &media, "guest-subdoc", reply_id)
        .await
        .ok_or_else(subget_err)?;
    if bytes.is_empty() {
        return Err(subget_err());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

struct ActiveGuestSession(InlineId);

impl Drop for ActiveGuestSession {
    fn drop(&mut self) {
        drop_session(self.0);
    }
}

struct InlineProgressWorker(tokio::task::JoinHandle<()>);

impl InlineProgressWorker {
    async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for InlineProgressWorker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(PartialEq)]
struct InlineProgress {
    text: String,
    markup: Option<Vec<Vec<crate::query::InlineButton>>>,
}

struct InlineProgressSink(tokio::sync::watch::Sender<Option<Arc<InlineProgress>>>);

impl InlineProgressSink {
    fn new(client: Client, state: Arc<AppState>, inline_id: InlineId) -> (Self, InlineProgressWorker) {
        let (sender, mut receiver) = tokio::sync::watch::channel::<Option<Arc<InlineProgress>>>(None);
        let worker = tokio::spawn(async move {
            let mut last = None;
            while receiver.changed().await.is_ok() {
                let Some(progress) = receiver.borrow_and_update().clone() else {
                    continue;
                };
                if last.as_ref() == Some(&progress) {
                    continue;
                }
                match edit_inline(&client, &state, inline_id, &progress.text, progress.markup.as_deref()).await {
                    Ok(()) => last = Some(progress),
                    Err(error) if error.contains("MESSAGE_NOT_MODIFIED") => last = Some(progress),
                    Err(error) => tracing::warn!(%error, "Guest progress edit failed"),
                }
            }
        });
        (Self(sender), InlineProgressWorker(worker))
    }
}

impl ProgressSink for InlineProgressSink {
    fn publish<'a>(
        &'a self,
        text: &'a str,
        reply_markup: Option<Vec<Vec<crate::query::InlineButton>>>,
    ) -> futures_util::future::BoxFuture<'a, Result<(), crate::miaospeed::domain::BackendError>> {
        Box::pin(async move {
            if !text.is_empty() {
                self.0.send_replace(Some(Arc::new(InlineProgress {
                    text: text.to_owned(),
                    markup: reply_markup,
                })));
            }
            Ok(())
        })
    }
}

/// Updates the inline message with the task error, image, or text report.
async fn publish_guest_result(
    client: &Client,
    state: &AppState,
    inline_id: InlineId,
    request: &TaskRequest,
    result: &crate::miaospeed::task_types::TaskResult,
) {
    let config = request.config(state);
    let lang = state.language();

    if let Some(text) = crate::miaospeed::publishing::result_error_text(&lang, result) {
        let _ = edit_inline(client, state, inline_id, &text, None).await;
        return;
    }

    let output = crate::miaospeed::publishing::effective_output(request);
    // Inline edits cannot set noforwards, so use the text report for protected images.
    if output == crate::miaospeed::task_types::OUTPUT_IMAGE && request.runtime.protectContent != Some(true) {
        let resources = state
            .resources_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("resources"));
        match crate::miaospeed::publishing::render_result_image_with_perf(
            request,
            result,
            &config,
            &lang,
            &resources,
            koipy_core::VERSION,
            crate::perf::RenderSource::Guest,
        ) {
            Ok(image) => {
                let caption = guest_image_caption(&config, &lang, request, result);
                match edit_inline_media(
                    client,
                    state,
                    inline_id,
                    &image.bytes,
                    "koipy-result.png",
                    &caption,
                    image.force_document,
                )
                .await
                {
                    Ok(()) => return,
                    Err(err) => tracing::warn!(error = %err, "guest 结果图发布失败，退化文本"),
                }
            }
            Err(err) => tracing::warn!(error = %err, "guest 结果图渲染失败，退化文本"),
        }
    }
    let text = crate::miaospeed::publishing::guest_compact_text(&lang, request, result);
    let _ = edit_inline(client, state, inline_id, &text, None).await;
}

/// Formats the caption for a guest result image.
fn guest_image_caption(
    config: &koipy_core::config::model::KoiConfig,
    lang: &koipy_core::localization::LanguagePack,
    request: &TaskRequest,
    result: &crate::miaospeed::task_types::TaskResult,
) -> String {
    let elapsed = result.timeUsed as i64;
    let total_elapsed = (crate::miaospeed::task_types::now_secs() - request.task.createTime) as i64;
    let trace = crate::miaospeed::publishing::result_trace_caption(config, request);
    crate::miaospeed::publishing::image_delivery_caption(lang, elapsed, total_elapsed, trace.as_deref())
}

/// Replaces the media in an inline message.
async fn edit_inline_media(
    client: &Client,
    state: &AppState,
    inline_id: InlineId,
    data: &[u8],
    name: &str,
    caption: &str,
    force_document: bool,
) -> Result<(), String> {
    let mut stream = data;
    let uploaded = client
        .upload_stream(&mut stream, data.len(), name.to_string())
        .await
        .map_err(|e| format!("上传结果图失败: {e}"))?;
    let media = if force_document {
        tl::enums::InputMedia::UploadedDocument(tl::types::InputMediaUploadedDocument {
            nosound_video: false,
            force_file: false,
            spoiler: false,
            file: uploaded.raw,
            thumb: None,
            mime_type: "image/png".to_string(),
            attributes: vec![tl::enums::DocumentAttribute::Filename(
                tl::types::DocumentAttributeFilename {
                    file_name: name.to_string(),
                },
            )],
            stickers: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        })
    } else {
        tl::enums::InputMedia::UploadedPhoto(tl::types::InputMediaUploadedPhoto {
            spoiler: false,
            live_photo: false,
            file: uploaded.raw,
            stickers: None,
            ttl_seconds: None,
            video: None,
        })
    };
    let (plain_caption, caption_entities) = parse_for_inline(state, caption);
    client
        .invoke(&tl::functions::messages::EditInlineBotMessage {
            no_webpage: true,
            invert_media: false,
            id: inline_id.to_tl(),
            message: Some(plain_caption),
            media: Some(media),
            reply_markup: None,
            entities: Some(caption_entities),
            rich_message: None,
        })
        .await
        .map(|_| ())
        .map_err(|e| format!("编辑内联结果图失败: {e}"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// 内联 id 的键与 TL 往返：会话表靠这个键定位，必须稳定。
    #[test]
    fn inline_id_key_and_tl_roundtrip() {
        let id = InlineId {
            dc_id: 2,
            id: 42,
            access_hash: -7,
            owner_id: None,
        };
        assert_eq!(id.key(), "inline:2:42:-7");
        let back = InlineId::from_tl(&id.to_tl()).expect("应能往返");
        assert_eq!(back, id);
    }

    /// `inputBotInlineMessageID64` 也要能原样往返（频道/部分 guest 会话）。
    #[test]
    fn inline_id64_key_and_tl_roundtrip() {
        let id = InlineId {
            dc_id: 4,
            id: 123,
            access_hash: -9,
            owner_id: Some(777),
        };
        assert_eq!(id.key(), "inline64:4:777:123:-9");
        let back = InlineId::from_tl(&id.to_tl()).expect("Id64 应能往返");
        assert_eq!(back, id);
        assert_ne!(id.key(), InlineId { owner_id: None, ..id }.key());
    }

    /// Checks the selection step for each session state.
    #[test]
    fn stage_of_maps_session_state() {
        assert_eq!(stage_of("selecting_slave"), GuestStage::Slave);
        assert_eq!(stage_of("selecting_sort"), GuestStage::Sort);
        assert_eq!(stage_of("selecting_script"), GuestStage::Script);
        assert_eq!(stage_of("ready"), GuestStage::Ready);
        // 已取消/已完成等终态按 ready 处理（不会再画选择页）。
        assert_eq!(stage_of("cancelled"), GuestStage::Ready);
    }

    fn state_with_parse_mode(mode: Option<&str>) -> AppState {
        let mut config = koipy_core::config::KoiConfig::default();
        config.bot.parseMode = mode.map(str::to_string);
        AppState::new(config, crate::state::builtin_language())
    }

    /// Checks that the configured parse mode formats guest progress bars.
    #[test]
    fn parse_for_inline_emits_code_entity_for_progress_bar() {
        use grammers_client::tl::enums::MessageEntity;

        let state = state_with_parse_mode(None); // 默认 MARKDOWN
        let (plain, entities) = parse_for_inline(&state, "[`====`]");
        assert_eq!(plain, "[====]", "反引号应被剥掉");
        assert!(
            entities.iter().any(|e| matches!(e, MessageEntity::Code(_))),
            "进度条应解析成 Code 实体，实际 {entities:?}"
        );
    }

    /// Checks that disabled guest mode rejects inline commands.
    #[test]
    fn parse_for_inline_respects_disabled_mode() {
        let state = state_with_parse_mode(Some("DISABLED"));
        let (plain, entities) = parse_for_inline(&state, "[`====`]");
        assert_eq!(plain, "[`====`]");
        assert!(entities.is_empty());
    }
}
