//! 任务执行 job（GAP-011 完整链路）。
//!
//! 由 telegram 层在发出回执后调用（**只有它能编辑 bot 自己那条消息**）：
//! 拉订阅 → Clash 清洗 → miaospeed 执行 → 出图 → 发送（失败退化为文本）。

use std::sync::Arc;

use serde_json::Value;

use crate::miaospeed::publishing;
use crate::queue::MessageOps;
use crate::queue::ws_message::{ImageData, ImageSendPriority};
use crate::state::AppState;
use crate::telegram::ops::TelegramOps;

/// 执行一次任务并把进度/结果回传到 `bot_msg_id`。
///
/// `plan` 由调用方（telegram 层）在**发回执之前**构造好：原版
/// `submit.py::submit_chat` 也是先有 `slavereq` 才能拼出带键盘的提交文案。
#[allow(clippy::too_many_arguments)]
pub async fn run_task_job(
    client: grammers_client::Client,
    state: Arc<AppState>,
    ctx: crate::command::MessageContext,
    chat_id: i64,
    bot_msg_id: i32,
    plan: crate::command::impls::task::TaskPlan,
) {
    let mut ops = TelegramOps::new(client, crate::telegram::resolve_parse_mode(&state.config()));
    let Some(executor) = state.task_executor() else {
        edit(&mut ops, chat_id, bot_msg_id, "❌任务执行链路尚未接入").await;
        return;
    };

    let _active = crate::ops::ActiveWork::Chat.track();
    let mut plan = plan;

    // 任务会话登记（对应原版 `submit.py::_create_chat_context` + `track`）：
    // 回执消息坐标 → task_id，供「停止测速」回调反查连接键。守卫析构即注销。
    plan.request.task.botMsgID = Some(bot_msg_id as i64);
    plan.request.task.botMsgChatID = Some(chat_id);
    let _session_guard = crate::cache::register_task_session(&plan.request.task.taskID, chat_id, bot_msg_id as i64);

    let config = state.config();
    let lang = state.language();

    // 1) 订阅拉取 + Clash 清洗 + 节点过滤（对应原版 `submit.prepare`）。
    let mut cleaner = match load_task_cleaner(&config, &lang, &plan.request).await {
        Ok(cleaner) => cleaner,
        Err(err) => {
            edit(&mut ops, chat_id, bot_msg_id, &format!("❌订阅获取失败：{err}")).await;
            return;
        }
    };
    // include/exclude 过滤 + 节点数上限 + DNS + 任务名兜底（GAP-012）。
    let submission = crate::miaospeed::submit::TaskSubmissionService::new(&config, &lang);
    if let Some(err) = submission.prepare_for_execution(&mut plan.request, &mut cleaner, false) {
        edit(&mut ops, chat_id, bot_msg_id, &err).await;
        return;
    }
    // CB-01：`callbacks.onMessage` / `onPreSend` 两个 HTTP 钩子（未配置时 `hooks` 为 None）。
    let hooks = crate::callbacks::HookRunner::new(&config, &lang);
    if let Some(hooks) = &hooks {
        if !hooks
            .on_message(&mut ops, &state, &ctx, &plan.request, chat_id, bot_msg_id)
            .await
        {
            return;
        }
        if !hooks
            .on_pre_send(&mut ops, &state, &ctx, &mut plan.request, chat_id, bot_msg_id)
            .await
        {
            return;
        }
    }

    // 2) 执行（MS-03 单后端 / MS-04 多后端）。
    let invoker = plan.request.task.creator.map(|id| id.to_string()).unwrap_or_default();
    // 对应 `submit.py:184`：准备就绪后按 creator 缓存，供 `/re` 复用。
    if let Some(creator) = plan.request.task.creator {
        crate::cache::store_slave_request(creator, &plan.request);
    }
    let execution = executor.execute(&mut plan.request, koipy_core::VERSION, &invoker).await;
    state.cron_hub().edit_queue.finish_message(chat_id, bot_msg_id).await;
    let mut result = match execution {
        Ok(result) => result,
        Err(err) => {
            tracing::warn!(error = %err, "任务执行失败");
            submit_fallback(&mut ops, &state, chat_id, bot_msg_id, &format!("❌任务执行失败：{err}")).await;
            return;
        }
    };
    // CB-01：`callbacks.onResult`（JSON 响应会合并进 `result.data`）。
    if let Some(hooks) = &hooks {
        hooks
            .on_result(&mut ops, &state, &ctx, &plan.request, &mut result, chat_id, bot_msg_id)
            .await;
    }

    // 3) 按 `?output=` 的实际形态发布；渲染不可用时退化为文本。
    let outcome = publish_result(&mut ops, &state, &plan.request, &result, chat_id, bot_msg_id).await;
    if outcome.should_delete_task_messages() {
        // 原版 `send_photo_queued`：产物入队后**立即删除回执**，
        // 群组里连用户那条指令消息一起删（私聊保留）。
        crate::telegram::delete_task_messages(&mut ops, chat_id, bot_msg_id, plan.request.task.messageID).await;
    } else {
        crate::query::clear_realtime_state(chat_id, i64::from(bot_msg_id));
    }
}

/// 结果发布后的消息清理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    MediaQueued,
    TextFallback,
}

impl PublishOutcome {
    pub(crate) fn should_delete_task_messages(self) -> bool {
        matches!(self, Self::MediaQueued)
    }
}

/// 按 `?output=` 的实际形态发布结果（原版 `ResultPublisher.publish` 的分派）。
///
/// `image`（默认）→ 结果图；`video` → mp4；`json` → JSON 文档。渲染失败一律退化为文本。
/// 图片/视频/JSON 都经图片队列发送（`force_document` 区分照片与文档）。
pub(crate) async fn publish_result(
    ops: &mut TelegramOps,
    state: &Arc<AppState>,
    request: &crate::miaospeed::task_types::TaskRequest,
    result: &crate::miaospeed::task_types::TaskResult,
    chat_id: i64,
    bot_msg_id: i32,
) -> PublishOutcome {
    let config = state.config();
    let lang = state.language();
    let resources = state
        .resources_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("resources"));
    let output = publishing::effective_output(request);
    let media_caption = publishing::result_delivery_caption(&lang, &config, request, result, true);
    let json_caption = publishing::result_delivery_caption(&lang, &config, request, result, false);

    if output != crate::miaospeed::task_types::OUTPUT_JSON
        && let Some(text) = pre_render_fallback_text(&lang, request, result)
    {
        submit_fallback(ops, state, chat_id, bot_msg_id, &text).await;
        return PublishOutcome::TextFallback;
    }

    let rendered = match output.as_str() {
        crate::miaospeed::task_types::OUTPUT_JSON => {
            let name = publishing::result_json_filename(request);
            let data = publishing::render_result_json(result).into_bytes();
            Ok((data, name, true, json_caption))
        }
        crate::miaospeed::task_types::OUTPUT_VIDEO => {
            match publishing::render_result_video(request, result, &config, &lang, &resources, koipy_core::VERSION)
                .await
            {
                Ok(video) => Ok((
                    video.bytes,
                    publishing::result_media_filename(request, "mp4"),
                    video.force_document,
                    media_caption,
                )),
                Err(err) => Err(err),
            }
        }
        _ => match publishing::render_result_image_with_perf(
            request,
            result,
            &config,
            &lang,
            &resources,
            koipy_core::VERSION,
            crate::perf::RenderSource::Task,
        ) {
            Ok(image) => Ok((
                image.bytes,
                publishing::result_media_filename(request, "png"),
                image.force_document,
                media_caption,
            )),
            Err(err) => Err(err),
        },
    };

    match rendered {
        Ok((bytes, name, force_document, caption)) => {
            // 对应原版 `if CONFIG.image.save: print(f"Image output: {path}")`：
            // 开关打开时把渲染结果额外落一份到 `<data_dir>/results/`。
            maybe_save_output(state, &name, &bytes);
            // 原版 `check.py:318` 的 `reply_to_msg_id=msg.id`：图片回复的是**用户那条指令消息**。
            //
            // 不能拿回执（`bot_msg_id`）当回复目标：入队后 `delete_task_messages`
            // 会立刻删掉回执，而图片队列是 cron 异步消费的，等真正发送时目标已不存在，
            // Telegram 会回 `MESSAGE_ID_INVALID`。
            let reply_to = request.task.messageID.map(|id| id as i32).unwrap_or(bot_msg_id);
            let message_thread_id = request
                .task
                .addons
                .get("topic_id")
                .and_then(Value::as_i64)
                .map(|id| id as i32);
            state.cron_hub().image_queue.put_image(
                chat_id,
                ImageData::Bytes(bytes),
                caption,
                reply_to,
                Some(name),
                force_document,
                config.runtime.protectContent.unwrap_or(false),
                ImageSendPriority::High,
                message_thread_id,
                now_secs(),
            );
            PublishOutcome::MediaQueued
        }
        Err(err) => {
            tracing::warn!(error = %err, "结果渲染失败，退化为文本");
            let text = publishing::render_result_fallback_text(&lang, &err, result);
            submit_fallback(ops, state, chat_id, bot_msg_id, &text).await;
            PublishOutcome::TextFallback
        }
    }
}

fn pre_render_fallback_text(
    lang: &koipy_core::localization::LanguagePack,
    request: &crate::miaospeed::task_types::TaskRequest,
    result: &crate::miaospeed::task_types::TaskResult,
) -> Option<String> {
    if let Some(error) = publishing::result_error_text(lang, result) {
        return Some(error);
    }
    if !publishing::has_required_result_columns(request, lang, result) {
        return Some(publishing::invalid_result_text(lang));
    }
    None
}

pub(crate) async fn submit_fallback(ops: &mut TelegramOps, state: &AppState, chat_id: i64, msg_id: i32, text: &str) {
    let hub = state.cron_hub();
    let queue = &hub.edit_queue;
    if queue.must_wait(chat_id, msg_id) {
        if queue.put_terminal(chat_id, msg_id, text) {
            return;
        }
    } else {
        match ops.edit_message_text(chat_id, msg_id, text, None).await {
            Ok(()) => return,
            Err(crate::error::Error::TelegramWait { kind, seconds }) => {
                queue.retry_at(chat_id, msg_id, kind, seconds);
                if queue.put_terminal(chat_id, msg_id, text) {
                    return;
                }
            }
            Err(error) => tracing::warn!(%error, chat_id, msg_id, "Task result edit failed"),
        }
    }
    tracing::warn!(chat_id, msg_id, "编辑任务消息失败，改为补发结果文本");
    if let Err(err) = ops.send_text(chat_id, text, None, None).await {
        tracing::warn!(error = %err, "补发任务结果文本失败");
    }
}

/// 对应原版 `if CONFIG.image.save: print(f"Image output: {path}") else: unlink()`。
///
/// 原版先把渲染结果落成临时文件、发送完再按开关决定保留还是删除；
/// Rust 侧渲染结果本来就在内存里，所以这里只在开关打开时**额外**写一份到 `results/`。
fn maybe_save_output(state: &AppState, name: &str, bytes: &[u8]) {
    if !state.config().image.save {
        return;
    }
    let Some(data_dir) = state.data_dir() else {
        return;
    };
    let dir = data_dir.join("results");
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!(error = %err, "创建 results 目录失败");
        return;
    }
    let path = dir.join(name);
    match std::fs::write(&path, bytes) {
        Ok(()) => tracing::info!("Image output: {}", path.display()),
        Err(err) => tracing::warn!(error = %err, "保存渲染结果失败"),
    }
}

async fn edit(ops: &mut TelegramOps, chat_id: i64, msg_id: i32, text: &str) {
    if let Err(err) = ops.edit_message_text(chat_id, msg_id, text, None).await {
        tracing::warn!(error = %err, "编辑任务消息失败");
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 订阅拉取 + Clash 清洗，返回**未过滤**的清洗器（节点过滤由调用方按 runtime 施加）。
///
/// 支持 http(s) 订阅地址、本地文件路径、直接给出的节点行文本。
pub async fn load_cleaner(
    config: &koipy_core::config::model::KoiConfig,
    url: &str,
) -> Result<koipy_core::cleaner::clash::ClashCleaner, String> {
    use koipy_core::collector::sub::{SubCollector, SubConfigResult};

    if url.trim().is_empty() {
        return Err("缺少订阅地址".to_string());
    }

    let raw: String = if url.starts_with("http://") || url.starts_with("https://") {
        // 对应原版 `submit.py::_resolve_clash_cleaner` + `check.py::is_reload`：
        // `bot.cacheTime` 秒内重复使用同一订阅地址时不再拉取（省流量、也避免触发限流）。
        //
        // ⚠️ 语义坑：`cacheTime: 0` **不是**「无限缓存」，而是「每次都重新拉」
        // （原版 `if cache_time == 0: pass` → `need_reload = True`）。
        // 想启用缓存请设为正数，官方示例是 60。
        let now = super::task_types::now_secs();
        match crate::cache::cached_sub_raw(url, config.bot.cacheTime, now) {
            Some(cached) => {
                tracing::info!(url, "订阅命中缓存（bot.cacheTime）");
                cached
            }
            None => {
                let mut collector = SubCollector::new(url, Some(config));
                let text = match collector.get_sub_config(None, None).await {
                    Ok(SubConfigResult::Data(bytes)) => String::from_utf8_lossy(&bytes).to_string(),
                    Ok(_) => return Err("订阅获取失败".to_string()),
                    Err(err) => return Err(err.to_string()),
                };
                if config.bot.cacheTime > 0 {
                    crate::cache::store_sub_raw(url, &text, super::task_types::now_secs());
                }
                text
            }
        }
    } else {
        std::fs::read_to_string(url).map_err(|e| format!("读取 {url} 失败: {e}"))?
    };

    Ok(cleaner_from_raw(&raw))
}

/// 任务订阅清洗：`tg://` / `invite://` 走内存正文，其余保持原订阅链路。
pub async fn load_task_cleaner(
    config: &koipy_core::config::model::KoiConfig,
    lang: &koipy_core::localization::LanguagePack,
    request: &crate::miaospeed::task_types::TaskRequest,
) -> Result<koipy_core::cleaner::clash::ClashCleaner, String> {
    if !request.task.url.starts_with("tg://") && !request.task.url.starts_with("invite://") {
        return load_cleaner(config, &request.task.url).await;
    }
    crate::cache::cached_document_subscription(&request.task.url)
        .map(|raw| cleaner_from_raw(&raw))
        .ok_or_else(|| {
            tracing::warn!(url = %request.task.url, "内存订阅正文缓存未命中");
            lang.get_or("subget_err", "❌获取订阅失败，出错域名:").to_string()
        })
}

/// 订阅原文 → 清洗器（[`load_cleaner`] 的后半段）。
///
/// guest 的 `tg://` 回复文档订阅拿到内存文本后也走这里（对应原版
/// `load_sub` 返回订阅正文、`prepare` 统一清洗的分工）。
pub fn cleaner_from_raw(raw: &str) -> koipy_core::cleaner::clash::ClashCleaner {
    use koipy_core::cleaner::clash::ClashCleaner;

    let mut cleaner = ClashCleaner::new(None, false);
    cleaner.load(raw);
    cleaner.check();
    if !cleaner.get_proxies().is_empty() {
        return cleaner;
    }

    // 转换输出对结构化文档会前置 #! 注释；行路径仍不带，回填保证 pass-info 不丢。
    let pass_info = cleaner.pass_info.clone();
    // 不是 Clash 配置：按节点行/整包订阅解析后再清洗。
    if let Ok(text) = koipy_core::subconvet::convert(raw, "clashmeta", false)
        && !text.trim().is_empty()
    {
        let mut converted = ClashCleaner::new(None, false);
        converted.load(&text);
        converted.check();
        converted.pass_info = pass_info;
        return converted;
    }
    cleaner
}

/// 订阅拉取 + 清洗并直接返回节点（无过滤）。保留给演练/自检使用。
pub async fn load_proxies(config: &koipy_core::config::model::KoiConfig, url: &str) -> Result<Vec<Value>, String> {
    let cleaner = load_cleaner(config, url).await?;
    Ok(yaml_proxies_to_json(&cleaner.get_proxies()))
}

fn yaml_proxies_to_json(proxies: &[serde_yaml::Value]) -> Vec<Value> {
    proxies.iter().filter_map(|p| serde_json::to_value(p).ok()).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn text_fallback_keeps_task_messages() {
        assert!(PublishOutcome::MediaQueued.should_delete_task_messages());
        assert!(!PublishOutcome::TextFallback.should_delete_task_messages());
    }

    #[test]
    fn backend_error_skips_image_rendering() {
        let lang = crate::state::builtin_language();
        let request = crate::miaospeed::task_types::TaskRequest::default();
        let mut result = crate::miaospeed::task_types::TaskResult::default();
        result.data.insert("error".to_string(), json!("后端连接失败"));

        let text = pre_render_fallback_text(&lang, &request, &result).expect("应直接显示任务错误");
        assert_eq!(text, "❌发生错误: 后端连接失败");
    }

    #[test]
    fn metadata_only_result_reports_invalid_data() {
        let lang = crate::state::builtin_language();
        let request = crate::miaospeed::task_types::TaskRequest::default();
        let mut result = crate::miaospeed::task_types::TaskResult::default();
        result.data.insert("thread".to_string(), json!([4]));

        let text = pre_render_fallback_text(&lang, &request, &result).expect("应提示结果无效");
        assert_eq!(text, "❌任务未返回有效的测速结果，请确认测速后端已启动且连接正常");
    }

    #[test]
    fn valid_result_continues_to_render() {
        let lang = crate::state::builtin_language();
        let request = crate::miaospeed::task_types::TaskRequest::default();
        let mut result = crate::miaospeed::task_types::TaskResult::default();
        result.data.insert("节点名称".to_string(), json!(["HK-01"]));

        assert!(pre_render_fallback_text(&lang, &request, &result).is_none());
    }

    /// 本地 Clash 配置文件 → 清洗出可测节点（覆盖节点来源链路，不联网）。
    #[tokio::test]
    async fn load_proxies_reads_clash_file() {
        let dir = std::env::temp_dir().join("koipy-job-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sub.yaml");
        std::fs::write(
            &path,
            "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n",
        )
        .unwrap();

        let config = koipy_core::config::model::KoiConfig::default();
        let proxies = load_proxies(&config, path.to_str().unwrap()).await.unwrap();
        assert_eq!(proxies.len(), 1, "应清洗出 1 个节点: {proxies:?}");
        assert_eq!(proxies[0]["name"], serde_json::json!("HK-01"));
        assert_eq!(proxies[0]["type"], serde_json::json!("ss"));

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn load_proxies_rejects_empty_url() {
        let config = koipy_core::config::model::KoiConfig::default();
        assert!(load_proxies(&config, "  ").await.is_err());
    }

    /// 回归（问题：同一订阅每次都重新拉取）：
    /// `load_cleaner` 命中 `SUB_CACHE` 时**不应再发起网络请求**。
    ///
    /// 手法：注入一份缓存正文，然后把地址指向一个必然连不上的域名 ——
    /// 只要能成功清洗出节点，就证明走的是缓存、没有联网。
    #[tokio::test]
    async fn load_cleaner_hits_sub_cache_without_network() {
        let config = koipy_core::config::model::KoiConfig::default();
        // 用不可解析的保留域名，确保「若有网络请求必定失败」。
        let url = "https://sub-cache-hit.invalid/sub";
        crate::cache::store_sub_raw(
            url,
            "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n",
            super::super::task_types::now_secs(),
        );

        let cleaner = load_cleaner(&config, url)
            .await
            .expect("命中缓存时不应联网，也不应失败");
        assert_eq!(cleaner.get_proxies().len(), 1, "缓存正文应被正常清洗");

        // `cacheTime: 0` → 语义是「每次都重新拉」，此时必须尝试联网（并因此失败）。
        let mut no_cache = config.clone();
        no_cache.bot.cacheTime = 0;
        assert!(
            load_cleaner(&no_cache, url).await.is_err(),
            "cacheTime=0 时必须重新拉取（必然失败）"
        );
    }

    /// `tg://` 来源直接读预下载正文，不再走订阅拉取。
    #[tokio::test]
    async fn load_task_cleaner_reads_tg_subdoc_from_cache() {
        let config = koipy_core::config::model::KoiConfig::default();
        let lang = crate::state::builtin_language();
        let url = "tg://unit-subdoc";
        crate::cache::store_sub_raw(
            url,
            "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n",
            crate::miaospeed::task_types::now_secs(),
        );
        let mut request = crate::miaospeed::task_types::TaskRequest::default();
        request.task.url = url.to_string();

        let cleaner = load_task_cleaner(&config, &lang, &request)
            .await
            .expect("tg:// 来源应命中预下载缓存");
        assert_eq!(cleaner.get_proxies().len(), 1);
    }

    /// `invite://` 文件正文同样直接读缓存，不再当本地路径。
    #[tokio::test]
    async fn load_task_cleaner_reads_invite_document_from_cache() {
        let config = koipy_core::config::model::KoiConfig::default();
        let lang = crate::state::builtin_language();
        let url = "invite://unit-subscription.yaml";
        crate::cache::store_sub_raw(
            url,
            "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n",
            crate::miaospeed::task_types::now_secs(),
        );
        let mut request = crate::miaospeed::task_types::TaskRequest::default();
        request.task.url = url.to_string();

        let cleaner = load_task_cleaner(&config, &lang, &request)
            .await
            .expect("invite:// 文件应命中内存正文");
        assert_eq!(cleaner.get_proxies().len(), 1);
    }

    /// 回归：结果文件名保留原版格式，并对规则名里的非法字符做清洗。
    #[test]
    fn result_media_filename_matches_original() {
        let mut request = crate::miaospeed::task_types::TaskRequest::default();
        request.task.site = "*.example.com".to_string();
        let name = publishing::result_media_filename(&request, "png");
        assert!(!name.contains(':'), "文件名不应含冒号: {name}");
        assert!(name.ends_with("-example.com.png"), "实际: {name}");

        request.task.site = "rule:name/sub".to_string();
        let name = publishing::result_media_filename(&request, "png");
        assert!(!name.contains(':'), "文件名不应含冒号: {name}");
        assert!(name.ends_with("-rule-name-sub.png"), "实际: {name}");
    }
}
