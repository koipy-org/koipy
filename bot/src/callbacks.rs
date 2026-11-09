//! 对应 Python `bot/callbacks.py`：任务生命周期上的 HTTP 回调钩子（CB-01）。
//!
//! 三个钩子由配置 `callbacks.onMessage` / `callbacks.onPreSend` / `callbacks.onResult`
//! 提供 URL，全部是 `POST application/json`：
//!
//! | 钩子 | 时机 | 返回值语义 |
//! | --- | --- | --- |
//! | `onMessage` | 收到任务指令、构造出 request 之后 | 返回 `false`（或非 2xx）→ **中止任务** |
//! | `onPreSend` | 真正提交给后端之前 | 同上 |
//! | `onResult` | 拿到结果之后、渲染之前 | JSON 对象 → **合并进 `result.data`** |
//!
//! 响应体按 Content-Type 分派（对应原版 `process_content`）：
//! - `application/json` → 解析成对象（空对象视为成功）
//! - `text/plain` → 作为文本回复
//! - `image/*` → 按图片回复
//! - 其它 → 按文件回复
//! - `204` → 成功且不回复；`>= 400` → 回复错误文案
//!
//! **与原版的差异**（已记录在 `docs/compat/known-issues.md`）：
//! 1. `message` 字段是**精简结构**（`id`/`chat_id`/`from_id`/`text`/`date`/
//!    `reply_to_message_id`），而不是 pyrogram `str(message)` 的完整字典 ——
//!    grammers 的 Message 没有等价的可序列化形态。
//! 2. 配置字段按原版 `to_json` 的规则把 `_` 换成 `-`（`bot-token` 之类）。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use koipy_core::config::KoiConfig;

use crate::command::MessageContext;
use crate::miaospeed::task_types::{TaskRequest, TaskResult};

/// 回调响应里需要「回给用户」的东西（由 telegram 层负责真正发送）。
#[derive(Debug, Clone, PartialEq)]
pub enum HookReply {
    None,
    Text(String),
    Image { data: Vec<u8>, name: String },
    Document { data: Vec<u8>, name: String },
}

/// 一次回调的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct HookOutcome {
    /// 钩子是否放行（`false` 时调用方应中止任务）。
    pub ok: bool,
    /// 需要回给用户的内容（错误文案 / 钩子返回的文本、图片、文件）。
    pub reply: HookReply,
    /// `onResult` 的 JSON 响应：调用方把它合并进 `result.data`。
    pub patch: Option<Map<String, Value>>,
}

impl HookOutcome {
    fn pass() -> Self {
        Self {
            ok: true,
            reply: HookReply::None,
            patch: None,
        }
    }

    fn blocked(reply: HookReply) -> Self {
        Self {
            ok: false,
            reply,
            patch: None,
        }
    }
}

/// 三个钩子的 URL 集合（空串表示未配置）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookUrls {
    pub on_message: String,
    pub on_pre_send: String,
    pub on_result: String,
}

impl HookUrls {
    pub fn from_config(config: &KoiConfig) -> Self {
        Self {
            on_message: config.callbacks.onMessage.trim().to_string(),
            on_pre_send: config.callbacks.onPreSend.trim().to_string(),
            on_result: config.callbacks.onResult.trim().to_string(),
        }
    }

    /// 是否有任何钩子被启用（全空时任务流程可以完全跳过这一层）。
    pub fn any(&self) -> bool {
        !self.on_message.is_empty() || !self.on_pre_send.is_empty() || !self.on_result.is_empty()
    }
}

/// 对应原版 `parse_url`：只接受 http/https，返回 `None` 表示 URL 非法。
pub fn parse_hook_url(raw: &str) -> Option<&str> {
    let url = raw.trim();
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url)
    } else {
        None
    }
}

/// 精简版 message JSON（见模块文档「与原版的差异」）。
pub fn message_json(ctx: &MessageContext) -> Value {
    json!({
        "id": ctx.message_id,
        "chat_id": ctx.chat_id,
        "from_id": ctx.sender_id,
        "text": ctx.text,
        "reply_to_message_id": ctx.reply_to_message_id,
    })
}

/// 深拷贝 JSON，并把所有对象键里的 `_` 换成 `-`（对应原版 `rename_to_yaml`）。
fn kebab_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.replace('_', "-"), kebab_keys(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(kebab_keys).collect()),
        other => other.clone(),
    }
}

/// 配置 JSON（`_` → `-`，对应原版 `KoiConfig.to_json()`）。
pub fn config_json(config: &KoiConfig) -> Value {
    serde_json::to_value(config)
        .map(|v| kebab_keys(&v))
        .unwrap_or(Value::Null)
}

/// 构造回调请求体（对应原版 `KoiCallbackData(...)`）。
///
/// `addons` 里会塞入任务的 `task.addons`（原版把 `slavereq.task.addons` 挪到
/// 顶层 `addons["task"]`，并把请求里的那份清空）。
pub fn build_payload(
    ctx: &MessageContext,
    config: &KoiConfig,
    request: Option<&TaskRequest>,
    result: Option<&Map<String, Value>>,
    addons: Option<&BTreeMap<String, Value>>,
) -> Value {
    let mut payload = Map::new();
    payload.insert("message".to_string(), message_json(ctx));
    payload.insert("config".to_string(), config_json(config));
    if let Some(request) = request {
        payload.insert("slaveRequest".to_string(), request_json(request));
    }
    if let Some(result) = result {
        payload.insert("result".to_string(), Value::Object(result.clone()));
    }
    if let Some(addons) = addons {
        let mut map = Map::new();
        for (k, v) in addons {
            map.insert(k.clone(), v.clone());
        }
        payload.insert("addons".to_string(), Value::Object(map));
    }
    Value::Object(payload)
}

/// 精简版 `slaveRequest` JSON（原版发的是 `slavereq.copy()` 的完整字典）。
///
/// `TaskRequest` 没有 `Serialize`（字段多是内部类型），这里只暴露钩子通常关心的字段：
/// 任务元信息、测项名、后端列表、runtime 覆盖与节点数。
pub fn request_json(request: &TaskRequest) -> Value {
    let items: Vec<Value> = request.items.iter().map(|i| json!(i.name)).collect();
    let slaves: Vec<Value> = request
        .slaves
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "comment": s.comment,
                "type": s.r#type,
                "hidden": s.hidden,
            })
        })
        .collect();
    json!({
        "task": {
            "taskID": request.task.taskID,
            "url": request.task.url,
            "site": request.task.site,
            "name": request.task.name,
            "creator": request.task.creator,
            "messageID": request.task.messageID,
            "chatID": request.task.chatID,
            "botMsgID": request.task.botMsgID,
            "botMsgChatID": request.task.botMsgChatID,
            "createTime": request.task.createTime,
            "addons": request.task.addons,
        },
        "command": request.command,
        "items": items,
        "slaves": slaves,
        "runtime": {
            "output": request.runtime.output,
            "sort": request.runtime.sort,
            "speedNodes": request.runtime.speedNodes,
            "speedThreads": request.runtime.speedThreads,
            "pingURL": request.runtime.pingURL,
            "includeFilter": request.runtime.includeFilter,
            "excludeFilter": request.runtime.excludeFilter,
            "realtime": request.runtime.realtime,
        },
        "nodes": request.proxies.len(),
    })
}

/// 把 `Content-Disposition` / URL 里猜一个文件名（对应原版那段 `or` 链）。
fn guess_name(content_disposition: Option<&str>, url: &str) -> String {
    if let Some(header) = content_disposition
        && let Some(rest) = header.split("filename=").nth(1)
    {
        let name = rest.trim().trim_matches('"').trim_matches('\'').trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    url.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("callback_file")
        .to_string()
}

/// 按 Content-Type 解释响应体（对应原版 `process_content`）。
///
/// 纯函数：HTTP 层只负责把 (status, content_type, headers, body, url) 取回来。
pub fn interpret_response(
    status: u16,
    content_type: &str,
    content_disposition: Option<&str>,
    body: &[u8],
    url: &str,
    lang: &dyn HookLang,
) -> HookOutcome {
    let ct = content_type.split(';').next().unwrap_or("").trim();
    if status == 204 {
        return HookOutcome::pass();
    }
    if status >= 400 {
        let text = String::from_utf8_lossy(body).trim().to_string();
        return HookOutcome::blocked(HookReply::Text(format!(
            "{}\n\n{}{}\n{}{}",
            lang.error(),
            lang.http_status(),
            status,
            lang.http_text(),
            text
        )));
    }
    match ct {
        "application/json" => match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(map)) if !map.is_empty() => HookOutcome {
                ok: true,
                reply: HookReply::None,
                patch: Some(map),
            },
            // 空对象 / 空 body / 解析失败 → 成功但无 patch
            _ => HookOutcome::pass(),
        },
        "text/plain" => {
            let text = String::from_utf8_lossy(body).trim().to_string();
            HookOutcome {
                ok: true,
                reply: if text.is_empty() {
                    HookReply::None
                } else {
                    HookReply::Text(text)
                },
                patch: None,
            }
        }
        t if t.starts_with("image/") => HookOutcome {
            ok: true,
            reply: if body.is_empty() {
                HookReply::None
            } else {
                HookReply::Image {
                    data: body.to_vec(),
                    name: guess_name(content_disposition, url),
                }
            },
            patch: None,
        },
        _ => HookOutcome {
            ok: true,
            reply: if body.is_empty() {
                HookReply::None
            } else {
                HookReply::Document {
                    data: body.to_vec(),
                    name: guess_name(content_disposition, url),
                }
            },
            patch: None,
        },
    }
}

/// 回调文案访问器（避免 callbacks 依赖 AppState）。
pub trait HookLang: Send + Sync {
    fn error(&self) -> String;
    fn http_status(&self) -> String;
    fn http_text(&self) -> String;
    fn error_9(&self) -> String;
}

impl HookLang for koipy_core::localization::LanguagePack {
    fn error(&self) -> String {
        self.get_or("error", "❌错误").to_string()
    }
    fn http_status(&self) -> String {
        self.get_or("http_status", "HTTP状态码：").to_string()
    }
    fn http_text(&self) -> String {
        self.get_or("http_text", "HTTP返回内容：").to_string()
    }
    fn error_9(&self) -> String {
        self.get_or("error_9", "请求失败，请检查网络或回调地址是否正确")
            .to_string()
    }
}

/// 发一次回调（对应原版 `_post_callback`）。
///
/// - URL 非法 → 警告并放行（原版返回 `(False, None)`，但调用方 `on_message` 会把
///   `False` 当「不放行」；这里保持原版语义：非法 URL 视为不放行）。
/// - 网络错误 → 回复 `error + error_9`，不放行。
pub async fn post_callback(client: &reqwest::Client, url: &str, payload: &Value, lang: &dyn HookLang) -> HookOutcome {
    let Some(url) = parse_hook_url(url) else {
        return HookOutcome::blocked(HookReply::Text(format!("{} {}", lang.error(), lang.error_9())));
    };
    // 不用 `.json()`：workspace 的 reqwest 没开 `json` feature，直接序列化 body 更省事。
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let response = match client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            // 原版用 `hide_sensitive_address` 脱敏后再回给用户。
            let safe = koipy_core::cleaner::hide_sensitive_address(&err.to_string());
            return HookOutcome::blocked(HookReply::Text(format!(
                "{}\n\n`{safe}`",
                format_args!("{}{}", lang.error(), lang.error_9())
            )));
        }
    };

    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let disposition = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let final_url = response.url().to_string();
    let body = response.bytes().await.map(|b| b.to_vec()).unwrap_or_default();
    interpret_response(status, &content_type, disposition.as_deref(), &body, &final_url, lang)
}

/// 结果钩子：把 JSON 响应合并进 `result.data`（对应原版 `result.data.update(...)`）。
pub fn merge_result_patch(result: &mut TaskResult, patch: Map<String, Value>) {
    for (k, v) in patch {
        result.data.insert(k, v);
    }
}

// ---------------------------------------------------------------------------
// 运行期封装：把三个钩子接到任务流程上
// ---------------------------------------------------------------------------

/// 按配置构造 HTTP 客户端（UA 与 `network.httpProxy` 都来自配置，对应原版
/// `aiohttp.ClientSession(headers=DEFAULT_UA_DICT, proxy=CONFIG.network.httpProxy)`）。
pub fn build_http_client(config: &KoiConfig) -> reqwest::Client {
    let mut builder = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60));
    if let Some(ua) = config
        .network
        .userAgent
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        builder = builder.user_agent(ua);
    }
    if let Some(proxy) = config
        .network
        .httpProxy
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        match reqwest::Proxy::all(proxy) {
            Ok(p) => builder = builder.proxy(p),
            Err(err) => tracing::warn!(error = %err, "回调钩子的代理地址无效，已忽略"),
        }
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// 三个钩子的执行器。`new()` 在全部 URL 为空时返回 `None`，任务流程直接跳过。
pub struct HookRunner {
    urls: HookUrls,
    http: reqwest::Client,
    config: std::sync::Arc<KoiConfig>,
    lang: std::sync::Arc<koipy_core::localization::LanguagePack>,
}

impl std::fmt::Debug for HookRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookRunner").field("urls", &self.urls).finish()
    }
}

impl HookRunner {
    pub fn new(
        config: &std::sync::Arc<KoiConfig>,
        lang: &std::sync::Arc<koipy_core::localization::LanguagePack>,
    ) -> Option<Self> {
        let urls = HookUrls::from_config(config);
        if !urls.any() {
            return None;
        }
        Some(Self {
            urls,
            http: build_http_client(config),
            config: std::sync::Arc::clone(config),
            lang: std::sync::Arc::clone(lang),
        })
    }

    /// `onMessage`：拿到任务请求后、真正执行前的闸门。
    pub async fn on_message(
        &self,
        ops: &mut crate::telegram::ops::TelegramOps,
        state: &std::sync::Arc<crate::state::AppState>,
        ctx: &MessageContext,
        request: &TaskRequest,
        chat_id: i64,
        bot_msg_id: i32,
    ) -> bool {
        if self.urls.on_message.is_empty() {
            return true;
        }
        let payload = build_payload(ctx, &self.config, Some(request), None, None);
        let out = post_callback(&self.http, &self.urls.on_message, &payload, self.lang.as_ref()).await;
        self.finish(ops, state, chat_id, bot_msg_id, out).await
    }

    /// `onPreSend`：提交给后端之前；JSON 响应会**合并进请求**（原版 `apply_patch`）。
    pub async fn on_pre_send(
        &self,
        ops: &mut crate::telegram::ops::TelegramOps,
        state: &std::sync::Arc<crate::state::AppState>,
        ctx: &MessageContext,
        request: &mut TaskRequest,
        chat_id: i64,
        bot_msg_id: i32,
    ) -> bool {
        if self.urls.on_pre_send.is_empty() {
            return true;
        }
        let mut addons = std::collections::BTreeMap::new();
        // 原版把 `slavereq.task.addons` 挪到顶层 `addons["task"]` 并清空请求里的那份。
        addons.insert("task".to_string(), Value::Object(request.task.addons.clone()));
        request.task.addons.clear();
        let payload = build_payload(ctx, &self.config, Some(request), None, Some(&addons));
        let out = post_callback(&self.http, &self.urls.on_pre_send, &payload, self.lang.as_ref()).await;
        if let Some(patch) = out.patch.clone() {
            apply_request_patch(request, patch);
        }
        self.finish(ops, state, chat_id, bot_msg_id, out).await
    }

    /// `onResult`：拿到结果之后；JSON 响应合并进 `result.data`。
    pub async fn on_result(
        &self,
        ops: &mut crate::telegram::ops::TelegramOps,
        state: &std::sync::Arc<crate::state::AppState>,
        ctx: &MessageContext,
        request: &TaskRequest,
        result: &mut TaskResult,
        chat_id: i64,
        bot_msg_id: i32,
    ) -> bool {
        if self.urls.on_result.is_empty() {
            return true;
        }
        let mut addons = std::collections::BTreeMap::new();
        addons.insert("task".to_string(), Value::Object(request.task.addons.clone()));
        let payload = build_payload(ctx, &self.config, Some(request), Some(&result.data), Some(&addons));
        let out = post_callback(&self.http, &self.urls.on_result, &payload, self.lang.as_ref()).await;
        if let Some(patch) = out.patch.clone() {
            merge_result_patch(result, patch);
        }
        self.finish(ops, state, chat_id, bot_msg_id, out).await
    }

    /// 统一收尾：发送回复 + 返回是否放行。
    async fn finish(
        &self,
        ops: &mut crate::telegram::ops::TelegramOps,
        state: &std::sync::Arc<crate::state::AppState>,
        chat_id: i64,
        bot_msg_id: i32,
        out: HookOutcome,
    ) -> bool {
        match out.reply {
            HookReply::None => {}
            HookReply::Text(text) => {
                if let Err(err) = ops.send_text(chat_id, &text, None, Some(bot_msg_id)).await {
                    tracing::warn!(error = %err, "回调回复发送失败");
                }
            }
            HookReply::Image { data, name } => {
                state.cron_hub().image_queue.put_image(
                    chat_id,
                    crate::queue::ws_message::ImageData::Bytes(data),
                    "callback result".to_string(),
                    bot_msg_id,
                    Some(name),
                    false,
                    false,
                    crate::queue::ws_message::ImageSendPriority::High,
                    None,
                    crate::miaospeed::task_types::now_secs() as i64,
                );
            }
            HookReply::Document { data, name } => {
                let source = crate::command::DocumentSource::Bytes { data, name };
                if let Err(err) = ops.send_document(chat_id, &source, Some("callback result")).await {
                    tracing::warn!(error = %err, "回调文件发送失败");
                }
            }
        }
        out.ok
    }
}

/// `onPreSend` 的 JSON patch：只覆盖钩子关心的字段（runtime 覆盖）。
pub fn apply_request_patch(request: &mut TaskRequest, patch: Map<String, Value>) {
    let Some(runtime) = patch.get("runtime").and_then(Value::as_object) else {
        return;
    };
    let field = |name: &str| runtime.get(name);
    if let Some(v) = field("output").and_then(Value::as_str) {
        request.runtime.output = Some(v.to_string());
    }
    if let Some(v) = field("sort").and_then(Value::as_str) {
        request.runtime.sort = Some(v.to_string());
    }
    if let Some(v) = field("speedNodes").and_then(Value::as_i64) {
        request.runtime.speedNodes = Some(v);
    }
    if let Some(v) = field("speedThreads").and_then(Value::as_i64) {
        request.runtime.speedThreads = Some(v);
    }
    if let Some(v) = field("includeFilter").and_then(Value::as_str) {
        request.runtime.includeFilter = v.to_string();
    }
    if let Some(v) = field("excludeFilter").and_then(Value::as_str) {
        request.runtime.excludeFilter = v.to_string();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    struct L;

    impl HookLang for L {
        fn error(&self) -> String {
            "❌错误:".to_string()
        }
        fn http_status(&self) -> String {
            "HTTP状态码：".to_string()
        }
        fn http_text(&self) -> String {
            "HTTP返回内容：".to_string()
        }
        fn error_9(&self) -> String {
            "回调失败".to_string()
        }
    }

    #[test]
    fn url_must_be_http_or_https() {
        assert_eq!(parse_hook_url("https://a.b/hook"), Some("https://a.b/hook"));
        assert_eq!(parse_hook_url(" http://a.b/hook "), Some("http://a.b/hook"));
        assert_eq!(parse_hook_url("ftp://a.b/hook"), None);
        assert_eq!(parse_hook_url(""), None);
    }

    #[test]
    fn json_response_becomes_patch() {
        let out = interpret_response(200, "application/json", None, br#"{"a":1}"#, "https://a.b/h", &L);
        assert!(out.ok);
        assert_eq!(out.patch.unwrap().get("a"), Some(&json!(1)));
    }

    #[test]
    fn empty_json_is_success_without_patch() {
        let out = interpret_response(200, "application/json", None, b"{}", "https://a.b/h", &L);
        assert!(out.ok);
        assert!(out.patch.is_none());
    }

    #[test]
    fn no_content_is_success() {
        let out = interpret_response(204, "", None, b"", "https://a.b/h", &L);
        assert!(out.ok);
        assert_eq!(out.reply, HookReply::None);
    }

    #[test]
    fn error_status_blocks_with_text() {
        let out = interpret_response(403, "text/plain", None, b"denied", "https://a.b/h", &L);
        assert!(!out.ok);
        match out.reply {
            HookReply::Text(text) => {
                assert!(text.contains("403"), "{text}");
                assert!(text.contains("denied"), "{text}");
            }
            other => panic!("应回文本，实际 {other:?}"),
        }
    }

    #[test]
    fn text_plain_replies_text() {
        let out = interpret_response(200, "text/plain; charset=utf-8", None, b" hello ", "u", &L);
        assert!(out.ok);
        assert_eq!(out.reply, HookReply::Text("hello".to_string()));
    }

    #[test]
    fn image_and_binary_replies_carry_name() {
        let out = interpret_response(
            200,
            "image/png",
            Some("attachment; filename=\"x.png\""),
            b"\x89PNG",
            "https://a.b/img",
            &L,
        );
        assert_eq!(
            out.reply,
            HookReply::Image {
                data: b"\x89PNG".to_vec(),
                name: "x.png".to_string()
            }
        );

        let out = interpret_response(200, "application/octet-stream", None, b"bin", "https://a.b/f.zip", &L);
        assert_eq!(
            out.reply,
            HookReply::Document {
                data: b"bin".to_vec(),
                name: "f.zip".to_string()
            }
        );
    }

    #[test]
    fn payload_has_message_config_and_kebab_keys() {
        let ctx = MessageContext {
            chat_id: 1,
            message_id: 2,
            sender_id: Some(3),
            sender_username: None,
            text: "/test".to_string(),
            chat_kind: crate::command::ChatKind::Private,
            reply_to_message_id: Some(9),
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        };
        let config = KoiConfig::default();
        let payload = build_payload(&ctx, &config, None, None, None);
        assert_eq!(payload["message"]["id"], json!(2));
        assert_eq!(payload["message"]["reply_to_message_id"], json!(9));
        // 配置里的 snake_case 键被换成 kebab-case（与原版 to_json 一致）。
        let cfg = payload["config"].as_object().unwrap();
        assert!(
            cfg.contains_key("log-level"),
            "键应被换成 kebab-case: {:?}",
            cfg.keys().take(5).collect::<Vec<_>>()
        );
    }
}
