//! Handles Telegram button presses and updates interactive messages.

use std::sync::Arc;
use std::time::Duration;

use grammers_client::Client;
use grammers_client::message::{InputMessage, ReplyMarkup};
use grammers_client::session::types::PeerKind;
use grammers_client::tl;
use grammers_client::update::CallbackQuery;
use tracing::warn;

use koipy_core::config::model::Rule;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use crate::command::ChatKind;
use crate::command::impls::rule::{menu_text, print_rule};

use crate::error::Result;
use crate::query::router::CallbackRoute;
use crate::query::{
    Api, InlineButton, RULE_ADMIN_CODE, SelectionCache, rule_detail_board, rule_list_board, script_names,
    script_selector_buttons_callback, script_selector_buttons_initial, slave_multi_selector_buttons,
    slave_selection_validate, slave_selector_buttons, sort_option_value, sort_selector_buttons, visible_rule_names,
    visible_slaves,
};
use crate::state::AppState;

use super::ops::markup_from_buttons;

/// Supplies fallback text for missing language keys.
macro_rules! lang_or {
    ($state:expr, $key:expr, $fallback:expr) => {
        $state
            .language()
            .get($key)
            .map(str::to_string)
            .unwrap_or_else(|| $fallback.to_string())
    };
}

fn panel_handler(route: &CallbackRoute) -> Option<crate::command::Handler> {
    match route {
        CallbackRoute::LicenseAbout => Some(crate::command::impls::info::about),
        _ => None,
    }
}

/// 处理一条 callback 更新。返回 `Ok(true)` 仅在要求进程退出时（当前无此路由）。
pub async fn handle_callback(client: &Client, state: &Arc<AppState>, query: CallbackQuery) -> Result<bool> {
    let route = crate::query::router::route(query.data());

    let config = state.config();
    // 按钮所在消息（可能加载失败——消息被删等）。
    // 内联按钮回调按设计没有可加载的聊天消息，guest 分支用内联消息 id 定位会话，
    // 不必尝试 load_message，否则每次点击都会打一条无害的 WARN。
    let message = if matches!(query.raw, tl::enums::Update::InlineBotCallbackQuery(_))
        || (!config.bot.strictMode && matches!(route, CallbackRoute::DemoImage))
    {
        None
    } else {
        match query.load_message().await {
            Ok(m) => Some(m),
            Err(err) => {
                warn!(error = %err, "callback 消息加载失败");
                None
            }
        }
    };

    if matches!(
        route,
        CallbackRoute::CfgReloadPage | CallbackRoute::CfgSaveAndReload | CallbackRoute::CfgReload
    ) && !crate::filters::is_actor_in(
        &config.admin,
        query.sender_id().bare_id(),
        query.sender().and_then(|p| p.username()),
    ) {
        let _ = query
            .answer()
            .alert(lang_or!(state, "is_not_admin", crate::filters::IS_NOT_ADMIN_FALLBACK))
            .send()
            .await;
        return Ok(false);
    }
    if config.bot.strictMode && matches!(query.raw, tl::enums::Update::BotCallbackQuery(_)) {
        let owner = if let Some(msg) = message.as_ref() {
            let chat = msg.peer_id().bot_api_dialog_id_unchecked();
            let cached = state
                .selection_cache(&selection_cache_key(msg))
                .and_then(|cache| cache.request?.task.creator);
            if chat > 0 {
                Some(chat)
            } else if cached.is_some() {
                cached
            } else {
                msg.get_reply()
                    .await
                    .ok()
                    .flatten()
                    .and_then(|reply| reply.sender_id())
                    .and_then(|id| id.bare_id())
            }
        } else {
            None
        };
        if !crate::filters::message::callback_master_allows(
            &config.user,
            true,
            &config.admin,
            owner,
            query.sender_id().bare_id(),
            query.sender().and_then(|p| p.username()),
        ) {
            let _ = query
                .answer()
                .alert(crate::filters::message::CALLBACK_DENY_TEXT)
                .send()
                .await;
            return Ok(false);
        }
    }
    if let (CallbackRoute::DemoImage, tl::enums::Update::BotCallbackQuery(update)) = (&route, &query.raw) {
        let text = lang_or!(state, "demo3", "正在生成示例图，请稍候…");
        if let Err(error) = query.answer().text(text).send().await {
            warn!(%error, "Failed to acknowledge demo request");
        }
        spawn_demo_image(
            Arc::clone(state),
            query.peer_id().bot_api_dialog_id_unchecked(),
            update.msg_id,
        );
        return Ok(false);
    }

    if matches!(
        route,
        CallbackRoute::RuleSettingPage { .. }
            | CallbackRoute::RuleSetting { .. }
            | CallbackRoute::RuleNew
            | CallbackRoute::RuleClose
    ) {
        let Some(msg) = message else {
            let _ = query.answer().send().await;
            return Ok(false);
        };
        let sender = query.sender_id().bare_id().unwrap_or_default();
        let username = query.sender().and_then(|p| p.username()).map(str::to_owned);
        let initiator = msg
            .get_reply()
            .await
            .ok()
            .flatten()
            .and_then(|m| m.sender_id())
            .and_then(|id| id.bare_id());
        let actor = RuleActor { id: sender, username };
        if !actor.authorized(state, initiator) {
            let _ = query
                .answer()
                .alert(lang_or!(state, "rule3", "❌无权操作"))
                .send()
                .await;
            return Ok(false);
        }
        let peer = query.sender_ref().await.ok().flatten();
        let _ = query.answer().send().await;
        let state = state.clone();
        let client = client.clone();
        tokio::spawn(async move {
            if let Err(error) = rule_callback(&client, &state, &msg, actor, peer, route).await {
                warn!(%error,"Rule callback failed");
            }
        });
        return Ok(false);
    }
    if let (Some(handler), Some(msg)) = (panel_handler(&route), message.as_ref()) {
        let _ = query.answer().send().await;
        let ops = super::ops::TelegramOps::new(client.clone(), super::resolve_parse_mode(&config));
        for action in handler(&super::context_from_message(msg), state) {
            super::send_action(&ops, state, client, msg, action).await?;
        }
        return Ok(false);
    }
    let selection_key = message.as_ref().map(selection_cache_key);
    let result: Result<()> = match (&route, &message, &selection_key) {
        (CallbackRoute::KeyboardClose, Some(msg), key) => {
            if let Some(key) = key {
                state.remove_selection_cache(key);
            }
            msg.delete().await.map_err(crate::Error::from)
        }
        (CallbackRoute::Cancel, Some(msg), key) => {
            if let Some(key) = key {
                state.remove_selection_cache(key);
            }
            let text = lang_or!(state, "b_cancel2", "✅测试任务已取消");
            msg.edit(parsed_input(state, &text)).await.map_err(crate::Error::from)
        }
        (CallbackRoute::CfgReloadPage, Some(msg), _) => {
            let (text, buttons) = crate::command::impls::power::reload_page(state);
            edit_or_reply(state, msg, &text, Some(buttons)).await
        }
        (CallbackRoute::CfgSaveAndReload, Some(msg), _) => {
            let ok = reload_config(state, true);
            let text = if ok {
                lang_or!(state, "reload_ok", "✅配置重载成功~")
            } else {
                lang_or!(state, "reload_err", "❌配置重载失败")
            };
            msg.edit(parsed_input(state, &text)).await.map_err(crate::Error::from)
        }
        (CallbackRoute::CfgReload, Some(msg), _) => {
            let ok = reload_config(state, false);
            let text = if ok {
                lang_or!(state, "reload_ok", "✅配置重载成功~")
            } else {
                lang_or!(state, "reload_err", "❌配置重载失败")
            };
            msg.edit(parsed_input(state, &text)).await.map_err(crate::Error::from)
        }
        (CallbackRoute::CfgPage { page }, Some(msg), _) => cfg_page(state, msg, *page).await,
        (CallbackRoute::CfgContent { index }, Some(msg), _) => cfg_content(state, msg, *index).await,
        (CallbackRoute::CfgComeback, Some(msg), _) => cfg_comeback(state, msg).await,
        (CallbackRoute::CfgDel, Some(msg), _) => cfg_del(state, msg).await,
        (CallbackRoute::CfgEdit, Some(msg), _) => cfg_edit(client, state, msg).await,
        (CallbackRoute::LangSelect { code }, Some(msg), _) => lang_callback(state, msg, code).await,
        (CallbackRoute::ScriptPage { page }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            cache.page = Some(*page);
            state.set_selection_cache(key, cache.clone());
            edit_script_selector(state, msg, &cache).await
        }
        (CallbackRoute::ScriptToggle { name }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            cache.toggle_script(name);
            state.set_selection_cache(key, cache.clone());
            edit_script_selector(state, msg, &cache).await
        }
        (CallbackRoute::ScriptOkPage, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            let page = cache.page.unwrap_or(1);
            cache.lock_page(page);
            state.set_selection_cache(key, cache.clone());
            let raw = script_names(&state.config());
            let buttons =
                script_selector_buttons_callback(&state.language(), &raw, &cache.selected, page, &cache.locked);
            let text = format!(
                "{}{}",
                state.language().get("selected_script").unwrap_or(""),
                python_set_repr(&cache.selected)
            );
            msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&buttons)))
                .await
                .map_err(crate::Error::from)
        }
        (CallbackRoute::Sort { key: sort_key }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            if let Some(value) = sort_option_value(sort_key) {
                cache.sort = Some(value.to_string());
            }
            state.set_selection_cache(key, cache.clone());
            if cache.invite {
                // 邀请只有「选后端 + 选排序」两步，排序完直接出深链键盘。
                return invite_after_selector(client, state, msg, &cache).await.map(|()| true);
            }
            if !cache.selected.is_empty() {
                submit_from_cache(client, state, msg, key).await
            } else {
                show_script_selector(state, msg, &cache).await
            }
        }
        (CallbackRoute::SlaveSelect { slave_id }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            cache.slave = Some(slave_id.clone());
            state.set_selection_cache(key, cache.clone());
            advance_after_slave(client, state, msg, key, &cache).await
        }
        (CallbackRoute::SlavePage { page }, Some(msg), _) => {
            let visible = visible_slaves(&state.config());
            let buttons = slave_selector_buttons(&state.language(), &visible, *page);
            let lang = state.language();
            let text = if msg.text() == lang.get("slave_multi_select").unwrap_or("") {
                lang.get("slave_select").unwrap_or("").to_string()
            } else {
                msg.text().to_string()
            };
            msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&buttons)))
                .await
                .map_err(crate::Error::from)
        }
        (CallbackRoute::SlaveMultiToggle { slave_id }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            if let Some(pos) = cache.slaves.iter().position(|s| s == slave_id) {
                cache.slaves.remove(pos);
            } else {
                cache.slaves.push(slave_id.clone());
            }
            state.set_selection_cache(key, cache.clone());
            edit_slave_multi_selector(state, msg, &cache).await
        }
        (CallbackRoute::SlaveMultiPage { page }, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            cache.page = Some(*page);
            state.set_selection_cache(key, cache.clone());
            edit_slave_multi_selector(state, msg, &cache).await
        }
        (CallbackRoute::SlaveMultiOk, Some(msg), Some(key)) => {
            let mut cache = state.selection_cache(key).unwrap_or_default();
            let empty_alert = state.language().get("error_4").unwrap_or("").to_string();
            let mut warning = None;
            match slave_selection_validate(&cache.slaves, false, &empty_alert, &mut warning) {
                Err(alert) => {
                    let _ = query.answer().alert(alert).send().await;
                    return Ok(false);
                }
                Ok(selected) => {
                    cache.slaves = selected;
                    cache.slave = Some("multi".to_string());
                }
            }
            state.set_selection_cache(key, cache.clone());
            advance_after_slave(client, state, msg, key, &cache).await
        }
        (CallbackRoute::Reverse, Some(msg), Some(key)) => {
            // Toggle selections in the cache because the message keyboard is unavailable.
            let mut cache = state.selection_cache(key).unwrap_or_default();
            let raw = script_names(&state.config());
            let page = cache.page.unwrap_or(1);
            for name in script_page_slice(&raw, page) {
                cache.toggle_script(&name);
            }
            state.set_selection_cache(key, cache.clone());
            edit_script_selector(state, msg, &cache).await
        }
        (CallbackRoute::TestAll, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, Some("all"), &[], true).await
        }
        (CallbackRoute::Alive, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, Some("ping"), &[], false).await
        }
        (CallbackRoute::OnlySpeed, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, Some("speed"), &[], false).await
        }
        (CallbackRoute::OnlyUSpeed, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, Some("uspeed"), &[], false).await
        }
        (CallbackRoute::OnlyTopo, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, Some("topo"), &[], false).await
        }
        (CallbackRoute::UdpType, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, None, &["UDP_TYPE"], false).await
        }
        (CallbackRoute::Hijack, Some(msg), Some(key)) => {
            apply_preset_and_submit(client, state, msg, key, None, &["TEST_HIJACK_DETECTION"], false).await
        }
        (CallbackRoute::ScriptOk, Some(msg), Some(key)) => submit_from_cache(client, state, msg, key).await,
        (CallbackRoute::SpeedRealtimeToggle, Some(msg), _) => {
            let sender_id = query.sender_id().bare_id().unwrap_or_default();
            if !crate::filters::is_user_actor(&state.config().user, sender_id, None) {
                let _ = query
                    .answer()
                    .alert(lang_or!(state, "realtime3", "❌没有权限执行此操作"))
                    .send()
                    .await;
                return Ok(false);
            }
            // 当前首按钮回调 == 被点按钮回调：realtime → CONNTESTIKM2，否则 CONNTESTIKM。
            let target = crate::query::realtime_toggle_target(&String::from_utf8_lossy(query.data()));
            let lang = state.language();
            let buttons = crate::query::realtime_keyboard(target, &*lang);
            crate::query::set_realtime_enabled(
                msg.peer_id().bot_api_dialog_id_unchecked(),
                i64::from(msg.id()),
                target == crate::query::RealtimeKeyboard::Realtime,
            );
            msg.edit(reedit_input(msg).reply_markup(markup_from_buttons(&buttons)))
                .await
                .map_err(crate::Error::from)
        }
        (CallbackRoute::SpeedStop, Some(msg), _) => {
            // `resolve_conn_key`：先按消息目标键从任务会话仓库解析出 task_id，
            // 未命中时回退 `"{chat_id}:{message_id}"`（与连接注册键同形）。
            let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
            let message_id = i64::from(msg.id());
            let resolved_task_id = crate::cache::resolve_task_id_for_message(chat_id, message_id);
            if !state.cron_hub().edit_queue.finish_message(chat_id, msg.id()).await {
                let _ = query.answer().send().await;
                return Ok(false);
            }
            let outcome = crate::query::stopspeed::stop_task_for_message(
                chat_id,
                message_id,
                resolved_task_id.as_deref(),
                &state.language(),
            );
            let text = if outcome.status.is_empty() {
                lang_or!(state, "ws_conn_err5", "❌测速任务已取消")
            } else {
                outcome.status
            };
            let _ = msg.reply(parsed_input(state, &text)).await;
            if msg.reply_markup().is_some() {
                let _ = msg
                    .edit(reedit_input(msg).reply_markup(ReplyMarkup::from_buttons(&[])))
                    .await;
            }
            Ok(())
        }
        // guest 内联流程：状态机在 `command::impls::guest`，I/O 在 `telegram::guest`。
        (CallbackRoute::Guest(route), _, _) => {
            crate::telegram::guest::handle_guest_button(
                client.clone(),
                std::sync::Arc::clone(state),
                &query,
                route.clone(),
            )
            .await
        }
        _ => {
            let _ = query
                .answer()
                .alert(lang_or!(state, "unknown_callback", "❌ 未知的回调类型"))
                .send()
                .await;
            Ok(())
        }
    };

    // 无论路由结果如何都要应答，避免客户端转圈。
    let _ = query.answer().send().await;
    result?;
    Ok(false)
}

fn spawn_demo_image(state: Arc<AppState>, chat_id: i64, reply_to: i32) {
    let caption = lang_or!(state, "demo5", "示例图");
    tokio::spawn(async move {
        let config = state.config();
        let resources = state
            .resources_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("resources"));
        let protect = config.runtime.protectContent.unwrap_or(false);
        let rendered = tokio::task::spawn_blocking(move || crate::demo::render_demo_png(&config, &resources)).await;
        match rendered {
            Ok(Ok(png)) => state.cron_hub().image_queue.put_image(
                chat_id,
                crate::queue::ws_message::ImageData::Bytes(png),
                caption,
                reply_to,
                Some("demo.png".to_string()),
                false,
                protect,
                crate::queue::ws_message::ImageSendPriority::Normal,
                None,
                crate::miaospeed::task_types::now_secs() as i64,
            ),
            Ok(Err(err)) => tracing::warn!(error = %err, "示例图渲染失败"),
            Err(err) => tracing::warn!(error = %err, "示例图渲染任务失败"),
        }
    });
}

/// Identifies the cached selection for a callback message.
fn selection_cache_key(message: &grammers_client::message::Message) -> String {
    let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
    let msg_id = message.reply_to_message_id().unwrap_or_else(|| message.id());
    format!("{chat_id}:{msg_id}")
}

/// Maximum wait for rule input.
const RULE_INPUT_TIMEOUT: Duration = Duration::from_secs(60);

fn chat_kind_of(msg: &grammers_client::message::Message) -> ChatKind {
    match msg.peer_id().kind() {
        PeerKind::User => ChatKind::Private,
        PeerKind::Chat => ChatKind::Group,
        PeerKind::Channel => ChatKind::Channel,
    }
}

struct RuleActor {
    id: i64,
    username: Option<String>,
}
impl RuleActor {
    fn authorized(&self, state: &AppState, initiator: Option<i64>) -> bool {
        let cfg = state.config();
        self.id > 0
            && Some(self.id) == initiator
            && crate::filters::is_member_actor(&cfg.admin, &cfg.user, self.id, self.username.as_deref())
    }
    fn owner(&self, state: &AppState) -> i64 {
        if crate::filters::is_admin_actor(&state.config().admin, self.id, self.username.as_deref()) {
            RULE_ADMIN_CODE
        } else {
            self.id
        }
    }
}

struct RuleDialog<'a> {
    client: &'a Client,
    state: &'a AppState,
    msg: &'a grammers_client::message::Message,
    actor: RuleActor,
    peer: Option<grammers_client::session::types::PeerRef>,
}
impl RuleDialog<'_> {
    async fn ask(&self, prompt: &str, first: bool) -> Option<String> {
        let state = self.state;
        let id = self.actor.id;
        if !self.actor.authorized(state, Some(id)) {
            return None;
        }
        let Some(rx) = state.register_pending_input(id) else {
            let _ = self
                .msg
                .reply(parsed_input(state, &lang_or!(state, "rule_busy", "已有输入请求")))
                .await;
            return None;
        };
        let sent = match self.peer {
            Some(peer) => self.client.send_message(peer, parsed_input(state, prompt)).await.ok(),
            None => None,
        };
        let Some(sent) = sent else {
            drop(rx);
            state.clear_pending_input(id);
            let _ = self
                .msg
                .reply(parsed_input(
                    state,
                    &lang_or!(state, "rule_dm_failed", "请先私聊机器人"),
                ))
                .await;
            return None;
        };
        if first && chat_kind_of(self.msg) != ChatKind::Private {
            let _ = self
                .msg
                .reply(parsed_input(state, &lang_or!(state, "rule_dm_sent", "请查看私聊")))
                .await;
        }
        let text = match tokio::time::timeout(RULE_INPUT_TIMEOUT, rx).await {
            Ok(Ok(text)) => text,
            _ => {
                state.clear_pending_input(id);
                let _ = sent
                    .reply(parsed_input(state, &lang_or!(state, "timeout1", "操作超时")))
                    .await;
                return None;
            }
        };
        if !self.actor.authorized(state, Some(id)) {
            let _ = sent
                .reply(parsed_input(state, &lang_or!(state, "rule3", "❌无权操作")))
                .await;
            return None;
        }
        if text.trim() == "/cancel" || text.trim().is_empty() {
            let _ = sent
                .reply(parsed_input(state, &lang_or!(state, "rule_cancelled", "已取消")))
                .await;
            return None;
        }
        Some(text.trim().to_owned())
    }
}

async fn rule_callback(
    client: &Client,
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    actor: RuleActor,
    peer: Option<grammers_client::session::types::PeerRef>,
    route: CallbackRoute,
) -> Result<()> {
    let dialog = RuleDialog {
        client,
        state,
        msg,
        actor,
        peer,
    };
    match route {
        CallbackRoute::RuleClose => msg.delete().await.map_err(crate::Error::from),
        CallbackRoute::RuleSettingPage { page } => {
            let names = visible_rule_names(&state.config().rules, dialog.actor.owner(state));
            let board = rule_list_board(&state.language(), &names, page);
            msg.edit(parsed_input(state, &menu_text(state, names.is_empty())).reply_markup(markup_from_buttons(&board)))
                .await
                .map_err(crate::Error::from)
        }
        CallbackRoute::RuleNew => rule_new_callback(&dialog).await,
        CallbackRoute::RuleSetting { action, name } => rule_setting(&dialog, action.as_deref(), name.as_deref()).await,
        _ => Ok(()),
    }
}

async fn rule_setting(dialog: &RuleDialog<'_>, action: Option<&str>, name: Option<&str>) -> Result<()> {
    let state = dialog.state;
    let msg = dialog.msg;
    let owner = dialog.actor.owner(state);
    let Some(name) = name.filter(|value| !value.is_empty()) else {
        msg.reply(parsed_input(state, &lang_or!(state, "rule8", "❌未找到该规则")))
            .await
            .map_err(crate::Error::from)?;
        return Ok(());
    };
    let Some(rule) = state
        .config()
        .rules
        .iter()
        .find(|rule| rule.name.as_deref() == Some(name))
        .cloned()
    else {
        msg.reply(parsed_input(state, &lang_or!(state, "rule8", "❌未找到该规则")))
            .await
            .map_err(crate::Error::from)?;
        return Ok(());
    };
    if rule.owner.unwrap_or(-1) != owner && owner != RULE_ADMIN_CODE {
        msg.reply(parsed_input(state, &lang_or!(state, "rule3", "❌没有权限操作该规则")))
            .await
            .map_err(crate::Error::from)?;
        return Ok(());
    }
    match action {
        Some("del") => {
            let mut config = (*state.config()).clone();
            config.rules.retain(|rule| rule.name.as_deref() != Some(name));
            match state.commit_config(config) {
                Ok(()) => {
                    let text = format!("{}`{name}`\n", lang_or!(state, "rule10", "✅已删除规则:"));
                    msg.edit(parsed_input(state, &text)).await.map_err(crate::Error::from)?;
                }
                Err(error) => {
                    warn!(error = %error, "规则删除保存失败");
                    let text = format!("{}`{name}`", lang_or!(state, "rule11", "❌删除失败:"));
                    msg.reply(parsed_input(state, &text))
                        .await
                        .map_err(crate::Error::from)?;
                }
            }
            Ok(())
        }
        Some("edit") => {
            let prompt = lang_or!(state, "rule_set_value", "请发送新的URL，发送 /cancel 取消");
            let Some(value) = dialog.ask(&prompt, true).await else {
                return Ok(());
            };
            let Some(url) = crate::command::impls::parse_url_simple(&value) else {
                msg.reply(parsed_input(
                    state,
                    &lang_or!(state, "rule_invalid_url", "❌无效的 URL"),
                ))
                .await
                .map_err(crate::Error::from)?;
                return Ok(());
            };
            let mut config = (*state.config()).clone();
            let owner = dialog.actor.owner(state);
            let Some(current) = config.rules.iter_mut().find(|r| {
                r.name.as_deref() == Some(name)
                    && r.owner == rule.owner
                    && (owner == RULE_ADMIN_CODE || r.owner == Some(owner))
            }) else {
                msg.reply(parsed_input(state, &lang_or!(state, "rule3", "❌无权操作")))
                    .await
                    .map_err(crate::Error::from)?;
                return Ok(());
            };
            current.url = Some(url);
            match state.commit_config(config) {
                Ok(()) => {
                    let text = print_rule(state, name, owner, chat_kind_of(msg));
                    let board = rule_detail_board(&state.language(), name, 1);
                    msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&board)))
                        .await
                        .map_err(crate::Error::from)?;
                }
                Err(error) => {
                    warn!(error = %error, "规则编辑保存失败");
                    let text = format!("{}{}", lang_or!(state, "rule6", "❌保存失败:"), name);
                    msg.reply(parsed_input(state, &text))
                        .await
                        .map_err(crate::Error::from)?;
                }
            }
            Ok(())
        }
        _ => {
            let text = print_rule(state, name, owner, chat_kind_of(msg));
            if text.is_empty() {
                msg.reply(parsed_input(state, &lang_or!(state, "rule8", "❌未找到该规则")))
                    .await
                    .map_err(crate::Error::from)?;
                return Ok(());
            }
            let board = rule_detail_board(&state.language(), name, 1);
            msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&board)))
                .await
                .map_err(crate::Error::from)?;
            Ok(())
        }
    }
}

async fn rule_new_callback(dialog: &RuleDialog<'_>) -> Result<()> {
    let state = dialog.state;
    let msg = dialog.msg;
    let sender_id = dialog.actor.id;
    let prompt = lang_or!(state, "rule_new_name_prompt", "请发送规则名称，发送 /cancel 取消");
    let Some(name) = dialog.ask(&prompt, true).await else {
        return Ok(());
    };
    if crate::query::rule_selector::BUILDIN_RULES.contains(&name.as_str()) {
        msg.reply(parsed_input(state, &lang_or!(state, "rule15", "❌不能使用内置规则名")))
            .await
            .map_err(crate::Error::from)?;
        return Ok(());
    }
    if state
        .config()
        .rules
        .iter()
        .any(|rule| rule.name.as_deref() == Some(name.as_str()))
    {
        msg.reply(parsed_input(
            state,
            &lang_or!(state, "rule_name_exists", "❌规则名称已存在"),
        ))
        .await
        .map_err(crate::Error::from)?;
        return Ok(());
    }
    let prompt = lang_or!(state, "rule_new_url_prompt", "请发送规则的URL，发送 /cancel 取消");
    let Some(value) = dialog.ask(&prompt, false).await else {
        return Ok(());
    };
    let Some(url) = crate::command::impls::parse_url_simple(&value) else {
        msg.reply(parsed_input(
            state,
            &lang_or!(state, "rule_invalid_url", "❌无效的 URL"),
        ))
        .await
        .map_err(crate::Error::from)?;
        return Ok(());
    };
    let mut config = (*state.config()).clone();
    if config.rules.iter().any(|r| r.name.as_deref() == Some(&name)) {
        msg.reply(parsed_input(
            state,
            &lang_or!(state, "rule_name_exists", "规则名称已存在"),
        ))
        .await
        .map_err(crate::Error::from)?;
        return Ok(());
    }
    config.rules.push(Rule {
        name: Some(name.clone()),
        url: Some(url),
        owner: Some(sender_id),
        ..Rule::default()
    });
    match state.commit_config(config) {
        Ok(()) => {
            let text = format!("{}{}", lang_or!(state, "rule4", "✅规则已保存:"), name);
            msg.reply(parsed_input(state, &text))
                .await
                .map_err(crate::Error::from)?;
        }
        Err(error) => {
            warn!(error = %error, "规则新建保存失败");
            let text = format!("{}{}", lang_or!(state, "rule6", "❌保存失败:"), name);
            msg.reply(parsed_input(state, &text))
                .await
                .map_err(crate::Error::from)?;
        }
    }
    Ok(())
}

/// Reloads configuration from disk and optionally saves pending changes first.
fn reload_config(state: &AppState, save: bool) -> bool {
    if save {
        let snapshot = (*state.config()).clone();
        if state.commit_config(snapshot).is_err() {
            return false;
        }
        return true;
    }
    match state.config_path() {
        Some(path) => match koipy_core::config::load_file(&path) {
            Ok(reloaded) => {
                state.replace_config(reloaded.config);
                true
            }
            Err(_) => false,
        },
        None => false,
    }
}

/// Reads the raw configuration for interactive editing.
fn raw_config(state: &Arc<AppState>) -> serde_yaml::Value {
    serde_yaml::Value::Mapping(state.config().raw_config().cloned().unwrap_or_default())
}

/// Updates the displayed configuration page.
async fn edit_config_page(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    page: &crate::query::config_selector::ConfigPage,
) -> Result<()> {
    msg.edit(parsed_input(state, &page.text).reply_markup(markup_from_buttons(&page.board)))
        .await
        .map_err(crate::Error::from)
}

/// Displays an error in the configuration editor.
async fn edit_config_error(state: &Arc<AppState>, msg: &grammers_client::message::Message, err: &str) -> Result<()> {
    let text = format!("{}{}", lang_or!(state, "error", "❌发生错误:"), err);
    if text == msg.text() {
        return Ok(());
    }
    msg.edit(parsed_input(state, &format!("{text} `{err}`")))
        .await
        .map_err(crate::Error::from)
}

/// Handles configuration page navigation.
async fn cfg_page(state: &Arc<AppState>, msg: &grammers_client::message::Message, page: i64) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::page(&state.language(), &raw, msg.text(), page) {
        Ok(page) => edit_config_page(state, msg, &page).await,
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// Opens a selected configuration entry.
async fn cfg_content(state: &Arc<AppState>, msg: &grammers_client::message::Message, index: usize) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::accept(&state.language(), &raw, msg.text(), &index.to_string()) {
        Ok(page) => edit_config_page(state, msg, &page).await,
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// Returns to the previous configuration level.
async fn cfg_comeback(state: &Arc<AppState>, msg: &grammers_client::message::Message) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::come_back(&state.language(), &raw, msg.text()) {
        Ok(Some(page)) => edit_config_page(state, msg, &page).await,
        Ok(None) => Ok(()),
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// Handles a configuration deletion request.
async fn cfg_del(state: &Arc<AppState>, msg: &grammers_client::message::Message) -> Result<()> {
    let lang = state.language();
    let Some(path) = crate::query::config_selector::delete_target(&lang, msg.text()) else {
        return Ok(());
    };
    let text = crate::command::impls::crud::execute_cmd(state, &format!("/del {path}"), true);
    let board = crate::query::config_selector::result_board(&lang);
    msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&board)))
        .await
        .map_err(crate::Error::from)
}

/// Prompts for a replacement configuration value.
async fn cfg_edit(client: &Client, state: &Arc<AppState>, msg: &grammers_client::message::Message) -> Result<()> {
    let lang = state.language();
    let Some(path) = crate::query::config_selector::delete_target(&lang, msg.text()) else {
        return Ok(());
    };
    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let Some(receiver) = state.register_pending_input(chat_id) else {
        return Ok(());
    };

    let prompt = lang
        .get_or("set_value2", "⏳ 请在60秒内输入新的值，按 /cancel 取消")
        .to_string();
    let Some(peer) = msg.peer_ref().await.ok().flatten() else {
        drop(receiver);
        state.clear_pending_input(chat_id);
        return Ok(());
    };
    let sent = client
        .send_message(peer, parsed_input(state, &prompt))
        .await
        .map_err(crate::Error::from)?;

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(60), receiver).await;
    state.clear_pending_input(chat_id);

    match outcome {
        Ok(Ok(value)) => {
            if value.trim() == "/cancel" {
                let _ = sent.delete().await;
                return Ok(());
            }
            let text = crate::command::impls::crud::execute_cmd(state, &format!("/set {path} {value}"), true);
            let board = crate::query::config_selector::result_board(&lang);
            let _ = sent.delete().await;
            let _ = msg.delete().await;
            client
                .send_message(
                    peer,
                    parsed_input(state, &text).reply_markup(markup_from_buttons(&board)),
                )
                .await
                .map_err(crate::Error::from)?;
            Ok(())
        }
        _ => msg
            .edit(parsed_input(
                state,
                lang.get_or("timeout1", "🗑️操作超时，接收器资源已丢弃"),
            ))
            .await
            .map_err(crate::Error::from),
    }
}

/// Applies a language choice from the keyboard.
async fn lang_callback(state: &Arc<AppState>, message: &grammers_client::message::Message, code: &str) -> Result<()> {
    let cmd = format!("/set translation.lang {}", code);
    let mut text = crate::command::impls::crud::execute_cmd(state, &cmd, true);

    let reloaded = super::refresh_language(state, code);
    let mut buttons: Option<Vec<Vec<InlineButton>>> = None;
    if reloaded {
        let template = lang_or!(state, "refresh_lang", "语言已切换为 `%1`");
        text.push_str("\n\n");
        text.push_str(&template.replace("%1", code));
        buttons = Some(vec![vec![InlineButton::localized(
            &lang_or!(state, "b_reload_conf", "{c:primary}♻️重载配置{}"),
            Api::CFG_RELOAD_PAGE,
        )]]);
    } else {
        let template = lang_or!(
            state,
            "refresh_lang_failed",
            "语言切换失败，未找到 `%1` 对应的语言包文件"
        );
        text.push_str("\n\n");
        text.push_str(&template.replace("%1", code));
    }

    let mut input = parsed_input(state, &text);
    if let Some(b) = buttons {
        input = input.reply_markup(markup_from_buttons(&b));
    }
    message.edit(input).await.map_err(crate::Error::from)
}

/// Refreshes the script keyboard without replacing the message text.
async fn edit_script_selector(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    cache: &SelectionCache,
) -> Result<()> {
    let raw = script_names(&state.config());
    let page = cache.page.unwrap_or(1);
    let buttons = script_selector_buttons_callback(&state.language(), &raw, &cache.selected, page, &cache.locked);
    msg.edit(reedit_input(msg).reply_markup(markup_from_buttons(&buttons)))
        .await
        .map_err(crate::Error::from)
}

/// Opens the first page of script choices.
async fn show_script_selector(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    cache: &SelectionCache,
) -> Result<()> {
    let raw = script_names(&state.config());
    let buttons = script_selector_buttons_initial(&state.language(), &raw, &cache.selected, 1);
    let text = state.language().get("script_select").unwrap_or("").to_string();
    msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&buttons)))
        .await
        .map_err(crate::Error::from)
}

/// Refreshes the multi-select backend keyboard.
async fn edit_slave_multi_selector(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    cache: &SelectionCache,
) -> Result<()> {
    let visible = visible_slaves(&state.config());
    let selected: std::collections::BTreeSet<String> = cache.slaves.iter().cloned().collect();
    let page = cache.page.unwrap_or(1);
    let buttons = slave_multi_selector_buttons(&state.language(), &visible, &selected, page);
    let text = state.language().get("slave_multi_select").unwrap_or("").to_string();
    msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&buttons)))
        .await
        .map_err(crate::Error::from)
}

/// Continues an invitation after the selection step.
async fn invite_after_selector(
    client: &Client,
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    cache: &SelectionCache,
) -> Result<()> {
    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let command_id = msg.reply_to_message_id().unwrap_or_else(|| msg.id());
    // 任务目标沿用指令解析结果（回复某条消息时是那条消息）。
    let target_id = cache
        .request
        .as_ref()
        .and_then(|request| request.task.messageID)
        .map(|id| id as i32)
        .unwrap_or(command_id);
    let owner_id = invite_owner_id(cache, chat_id);
    let target_user_id = cache.invite_target_uid.unwrap_or(owner_id);
    let owner_name = match msg.get_reply().await {
        Ok(Some(reply)) => super::resolve_sender_display(client, &reply, owner_id).await,
        Ok(None) => owner_id.to_string(),
        Err(err) => {
            warn!(error = %err, "邀请：读取原始指令消息失败");
            owner_id.to_string()
        }
    };
    let _ = msg.delete().await;
    crate::telegram::invite::start_invite(
        client,
        state,
        crate::telegram::invite::InviteTarget {
            target_chat_id: chat_id,
            target_message_id: target_id,
            command_message_id: command_id,
            target_user_id,
            owner_id,
            owner_name,
            topic_id: super::message_topic_id(msg),
        },
    )
    .await
}

/// 邀请会话必须按任务创建者的用户 UID 建键；群 chat ID 不能替代。
fn invite_owner_id(cache: &SelectionCache, fallback: i64) -> i64 {
    cache
        .request
        .as_ref()
        .and_then(|request| request.task.creator)
        .unwrap_or(fallback)
}

/// Copies cached selections into a task request.
pub(crate) fn apply_selection_cache(
    cache: &SelectionCache,
    request: &mut crate::miaospeed::task_types::TaskRequest,
    config: &koipy_core::config::model::KoiConfig,
) {
    request.runtime.sort = Some(cache.sort.clone().unwrap_or_else(|| "订阅原序".to_string()));
    let selected: Vec<String> = cache.selected.iter().cloned().collect();
    request.merge_items(&selected, config);
    let slaves: Vec<koipy_core::config::model::MiaoSpeedSlave> = config
        .slaveConfig
        .parsed_slaves()
        .iter()
        .filter_map(crate::miaospeed::task_types::miaospeed_slave)
        .cloned()
        .collect();
    if let Some(slave) = cache.slave.as_deref().filter(|s| !s.is_empty()) {
        request.set_slave(&[slave], &slaves, None);
    }
    if !cache.slaves.is_empty() {
        let ids: Vec<&str> = cache.slaves.iter().map(String::as_str).collect();
        request.set_slave(&ids, &slaves, None);
    }
}

/// Advances task setup after backend selection.
async fn advance_after_slave(
    client: &Client,
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    key: &str,
    cache: &SelectionCache,
) -> Result<()> {
    if cache.sort.is_some() {
        if !cache.selected.is_empty() {
            return submit_from_cache(client, state, msg, key).await;
        }
        if cache.invite {
            return invite_after_selector(client, state, msg, cache).await;
        }
        show_script_selector(state, msg, cache).await
    } else {
        let buttons = sort_selector_buttons(&state.language());
        let text = state.language().get("sort_select").unwrap_or("").to_string();
        msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&buttons)))
            .await
            .map_err(crate::Error::from)
    }
}

/// Applies preset test items and submits the task.
async fn apply_preset_and_submit(
    client: &Client,
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    key: &str,
    preset: Option<&str>,
    items: &[&str],
    include_configured: bool,
) -> Result<()> {
    let mut cache = state.selection_cache(key).unwrap_or_default();
    if include_configured {
        cache.selected.extend(script_names(&state.config()));
    }
    if let Some(preset) = preset {
        cache
            .selected
            .extend(BuiltinItemPresetCatalog::items(preset).iter().map(|s| (*s).to_string()));
    }
    cache.selected.extend(items.iter().map(|s| (*s).to_string()));
    state.set_selection_cache(key, cache);
    submit_from_cache(client, state, msg, key).await
}

/// Submits the task stored in the selection cache.
async fn submit_from_cache(
    client: &Client,
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    key: &str,
) -> Result<()> {
    let Some(cache) = state.selection_cache(key) else {
        warn!("cache_not_found: {key}");
        return Ok(());
    };
    let Some(mut request) = cache.request.clone() else {
        warn!("cache_not_found: {key}");
        return Ok(());
    };
    let config = request.config(state);
    let lang = state.language();

    // 排序 / 测项 / 后端：与邀请流程共用同一套落地逻辑。
    apply_selection_cache(&cache, &mut request, &config);

    if request.task.messageID.is_none() || request.task.chatID.is_none() {
        let text = lang.get("parse_task_name").unwrap_or("").to_string();
        let _ = msg.edit(parsed_input(state, &text)).await;
        return Ok(());
    }

    let _ = msg.delete().await;

    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let target_id = msg.reply_to_message_id().unwrap_or_else(|| msg.id());
    let bot_msg_id = super::send_task_receipt(
        client,
        state,
        &request,
        chat_id,
        target_id,
        super::message_topic_id(msg),
    )
    .await?;

    state.remove_selection_cache(key);
    let job_state = Arc::clone(state);
    let job_client = client.clone();
    tokio::spawn(async move {
        crate::telegram::run_selected_task_job(job_client, job_state, chat_id, bot_msg_id, request).await;
    });
    Ok(())
}

/// 脚本选择器当前页可见的脚本名（PAGE_SIZE = row*column = 5*2 = 10）。
fn script_page_slice(raw: &[String], page: i64) -> Vec<String> {
    const PER_PAGE: i64 = 10;
    let page = page.max(1);
    let start = ((page - 1) * PER_PAGE) as usize;
    let end = (start + PER_PAGE as usize).min(raw.len());
    raw.get(start..end).map(<[String]>::to_vec).unwrap_or_default()
}

/// Formats a set of values for display.
fn python_set_repr(set: &std::collections::BTreeSet<String>) -> String {
    if set.is_empty() {
        return "set()".to_string();
    }
    let inner = set.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    format!("{{{inner}}}")
}

/// Parses outgoing text with the configured message mode.
fn parsed_input(state: &AppState, text: &str) -> InputMessage {
    let (plain, entities) = crate::telegram::parse_plain(text, crate::telegram::resolve_parse_mode(&state.config()));
    InputMessage::new().text(plain).fmt_entities(entities)
}

/// Updates the input prompt for another edit.
fn reedit_input(msg: &grammers_client::message::Message) -> InputMessage {
    InputMessage::new()
        .text(msg.text().to_string())
        .fmt_entities(msg.fmt_entities().cloned().unwrap_or_default())
}

/// 编辑消息；消息加载失败时回退为一条新回复。
async fn edit_or_reply(
    state: &AppState,
    message: &grammers_client::message::Message,
    text: &str,
    buttons: Option<Vec<Vec<InlineButton>>>,
) -> Result<()> {
    let mut input = parsed_input(state, text);
    if let Some(b) = buttons {
        input = input.reply_markup(markup_from_buttons(&b));
    }
    message.edit(input).await.map_err(crate::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::miaospeed::task_types::{Task, TaskRequest};

    #[test]
    fn reload_saves_or_discards_pending_changes() -> koipy_core::Result<()> {
        use koipy_core::config::{KoiConfig, load_file};
        let dir = std::env::temp_dir().join(format!("koipy_reload_{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).expect("create test directory");
        let path = dir.join("config.yaml");
        let original = "bot:\n  antiGroup: false\n";
        std::fs::write(&path, original).expect("write test config");
        let pending = KoiConfig::from_yaml_str("bot:\n  antiGroup: true\n")?;
        let state = AppState::new(pending.clone(), crate::state::builtin_language());
        state.set_config_path(path.clone());
        assert!(reload_config(&state, false));
        assert!(!state.config().bot.antiGroup);
        assert_eq!(std::fs::read_to_string(&path).expect("read test config"), original);
        state.replace_config(pending);
        assert!(reload_config(&state, true));
        assert!(state.config().bot.antiGroup);
        assert!(load_file(&path)?.config.bot.antiGroup);
        std::fs::remove_dir_all(dir).expect("remove test directory");
        Ok(())
    }

    #[test]
    fn panel_about_button_matches_about_command() {
        use crate::command::impls::info;
        use crate::command::{Action, MessageContext};
        let state = AppState::new(Default::default(), crate::state::builtin_language());
        let mut ctx = MessageContext {
            chat_id: 1,
            sender_id: Some(1),
            sender_username: None,
            message_id: 2,
            text: "/panel".into(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        };
        let actions = info::panel(&ctx, &state);
        let [Action::ReplyKeyboard { buttons, .. }] = actions.as_slice() else {
            panic!("Expected a panel keyboard");
        };
        let route = crate::query::router::route(buttons[0][0].callback_data.as_bytes());
        let handler = panel_handler(&route).expect("Missing panel about handler");
        let reply = handler(&ctx, &state);
        ctx.text = "/about".into();
        assert_eq!(reply, info::about(&ctx, &state));
    }

    #[test]
    fn rule_menu_requires_the_original_author_and_current_permissions() {
        let mut cfg = koipy_core::config::KoiConfig::default();
        cfg.admin.push(7.into());
        let app = AppState::new(cfg, crate::state::builtin_language());
        let actor = RuleActor { id: 7, username: None };
        assert!(actor.authorized(&app, Some(7)));
        assert!(!actor.authorized(&app, Some(8)));
        assert!(!actor.authorized(&app, None));
        app.replace_config(Default::default());
        assert!(!actor.authorized(&app, Some(7)));
    }

    #[test]
    fn invite_owner_uses_task_creator_instead_of_group_chat() {
        let cache = SelectionCache {
            request: Some(TaskRequest {
                task: Task {
                    creator: Some(42),
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(invite_owner_id(&cache, -1_234_567_890), 42);
    }

    #[test]
    fn invite_owner_falls_back_to_chat_id_without_request() {
        assert_eq!(invite_owner_id(&SelectionCache::default(), 42), 42);
    }
}
