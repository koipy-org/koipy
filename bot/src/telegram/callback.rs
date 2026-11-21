//! CallbackQuery 的执行层（TG-04 接线）：把 [`crate::query::router`] 的路由
//! 决策作用到 grammers Client + [`AppState`] 上。
//!
//! 对应原版各 callback handler（`curd_callback` / `lang_callback` /
//! `ScriptSelector.*` / `keyboard.close/cancel` 等）。离线部分（状态机、
//! 按钮矩阵、编码）已在 `crate::query` 覆盖差分，这里只做 I/O 编排。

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
use crate::command::impls::rule::{owner_of, print_rule};

use crate::error::Result;
use crate::query::router::CallbackRoute;
use crate::query::{
    Api, InlineButton, RULE_ADMIN_CODE, SelectionCache, rule_detail_board, rule_list_board, script_names,
    script_selector_buttons_callback, script_selector_buttons_initial, slave_multi_selector_buttons,
    slave_selection_validate, slave_selector_buttons, sort_option_value, sort_selector_buttons, submission_keyboard,
    submission_text, visible_rule_names, visible_slaves,
};
use crate::state::AppState;

use super::ops::markup_from_buttons;

/// lang 键缺失时使用的原版 dataclass 默认值。
macro_rules! lang_or {
    ($state:expr, $key:expr, $fallback:expr) => {
        $state
            .language()
            .get($key)
            .map(str::to_string)
            .unwrap_or_else(|| $fallback.to_string())
    };
}

/// 处理一条 callback 更新。返回 `Ok(true)` 仅在要求进程退出时（当前无此路由）。
pub async fn handle_callback(client: &Client, state: &Arc<AppState>, query: CallbackQuery) -> Result<bool> {
    let route = crate::query::router::route(query.data());

    // 按钮所在消息（可能加载失败——消息被删等）。
    // 内联按钮回调按设计没有可加载的聊天消息，guest 分支用内联消息 id 定位会话，
    // 不必尝试 load_message，否则每次点击都会打一条无害的 WARN。
    let message = if matches!(query.raw, tl::enums::Update::InlineBotCallbackQuery(_)) {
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
            let text = reload_page_text(state);
            let buttons = vec![vec![
                InlineButton::localized(
                    &lang_or!(state, "reload4_button", "{c:primary}‣ 选项1 {}"),
                    Api::CFG_SAVE_AND_RELOAD,
                ),
                InlineButton::localized(
                    &lang_or!(state, "reload5_button", "{c:primary}‣ 选项2 {}"),
                    Api::CFG_RELOAD,
                ),
            ]];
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
        (CallbackRoute::RuleSettingPage { page }, Some(msg), _) => {
            let sender = query.sender_id().bare_id().unwrap_or_default();
            let owner = owner_of(state, sender);
            let names = visible_rule_names(&state.config().rules, owner);
            let board = rule_list_board(&state.language(), &names, *page);
            let text = msg.text().to_string();
            msg.edit(parsed_input(state, &text).reply_markup(markup_from_buttons(&board)))
                .await
                .map_err(crate::Error::from)
        }
        (CallbackRoute::RuleSetting { action, name }, Some(msg), _) => {
            let sender = query.sender_id().bare_id().unwrap_or_default();
            rule_setting(state, msg, sender, action.as_deref(), name.as_deref()).await
        }
        (CallbackRoute::RuleNew, Some(msg), _) => {
            let sender = query.sender_id().bare_id().unwrap_or_default();
            rule_new_callback(state, msg, sender).await
        }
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
            // 原版 `select_page_ok`：锁定当前页并显示「已完成本页提交」。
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
            // 原版 `SortSelector.accept`：写入排序后 **先看 invite**，再看有没有选中脚本。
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
            // 原版 `SlaveSelector.accept`：设置单选后端后走共用推进逻辑。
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
            // 原版 `SlaveMultiSelector.ok`：多选校验后设置 slave="multi" 再推进。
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
            // 原版 `editkeybord_reverse` 翻转消息键盘上内容按钮的 ✅/❌（不改缓存）。
            // TODO: grammers 读不到消息的 inline keyboard，改为在缓存层翻转当前页脚本的勾选。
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
        (CallbackRoute::LicenseAbout, Some(_msg), _) => Ok(()),
        // `/demo` 的示例图（对应原版 `demo.py::demo_callback`）。
        (CallbackRoute::DemoImage, Some(msg), _) => {
            let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
            let reply_to = msg.id();
            let state = std::sync::Arc::clone(state);
            let caption = lang_or!(state, "demo5", "示例图");
            tokio::spawn(async move {
                let config = state.config();
                let resources = state
                    .resources_dir()
                    .unwrap_or_else(|| std::path::PathBuf::from("resources"));
                // 绘图是 CPU 密集的，放到阻塞线程池里跑。
                let rendered =
                    tokio::task::spawn_blocking(move || crate::demo::render_demo_png(&config, &resources)).await;
                match rendered {
                    Ok(Ok(png)) => state.cron_hub().image_queue.put_image(
                        chat_id,
                        crate::queue::ws_message::ImageData::Bytes(png),
                        caption,
                        reply_to,
                        Some("demo.png".to_string()),
                        false,
                        false,
                        crate::queue::ws_message::ImageSendPriority::Normal,
                        None,
                        crate::miaospeed::task_types::now_secs() as i64,
                    ),
                    Ok(Err(err)) => tracing::warn!(error = %err, "示例图渲染失败"),
                    Err(err) => tracing::warn!(error = %err, "示例图渲染任务失败"),
                }
            });
            Ok(())
        }
        // 实时渲染开关（对应 `bot/impl/query/realtime.py::change_realtime`）。
        (CallbackRoute::SpeedRealtimeToggle, Some(msg), _) => {
            let sender_id = query.sender_id().bare_id().unwrap_or_default();
            // 原版只认 `CONFIG.user`（不含 admin），无权限时弹 alert 并中止。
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
            // 记下开关状态：后续的进度编辑要沿用（原版是每次读消息上的按钮判断）。
            crate::query::set_realtime_enabled(
                msg.peer_id().bot_api_dialog_id_unchecked(),
                i64::from(msg.id()),
                target == crate::query::RealtimeKeyboard::Realtime,
            );
            msg.edit(reedit_input(msg).reply_markup(markup_from_buttons(&buttons)))
                .await
                .map_err(crate::Error::from)
        }
        // 停止测速（对应 `bot/impl/query/stopspeed.py::stop`）。
        (CallbackRoute::SpeedStop, Some(msg), _) => {
            // `resolve_conn_key`：先按消息目标键从任务会话仓库解析出 task_id，
            // 未命中时回退 `"{chat_id}:{message_id}"`（与连接注册键同形）。
            let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
            let message_id = i64::from(msg.id());
            let resolved_task_id = crate::cache::resolve_task_id_for_message(chat_id, message_id);
            let outcome = crate::query::stopspeed::stop_task_for_message(
                chat_id,
                message_id,
                resolved_task_id.as_deref(),
                &state.language(),
            );
            // 原版 `status or str(lang.ws_conn_err5)`：取消成功时 status 为空串 → 「已取消」。
            let text = if outcome.status.is_empty() {
                lang_or!(state, "ws_conn_err5", "❌测速任务已取消")
            } else {
                outcome.status
            };
            // 原版 `_publish_status`：在任务消息下 **回复** 状态文案（不编辑它）。
            let _ = msg.reply(parsed_input(state, &text)).await;
            // 原版 `call.message.edit_reply_markup()`：去掉实时/停止按钮。
            // grammers 无专用的「只改键盘」接口，用空 inline markup 重写同文本实现。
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

/// callback 目标键（原版 `gen_key(call.message.reply_to_message)` =
/// `f"{chat.id}:{msg.id}"`；这里以按钮消息自身的回复目标为键，
/// 无回复目标时退化为按钮消息本身）。
fn selection_cache_key(message: &grammers_client::message::Message) -> String {
    let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
    let msg_id = message.reply_to_message_id().unwrap_or_else(|| message.id());
    format!("{chat_id}:{msg_id}")
}

/// 原版 `reload_cfg_page` 的确认页文本。
fn reload_page_text(state: &AppState) -> String {
    let lang = |k: &str| state.language().get(k).unwrap_or("").to_string();
    format!(
        "{}{}{}\n{}{}",
        lang("reload1"),
        lang("reload4"),
        lang("reload2"),
        lang("reload5"),
        lang("reload3"),
    )
}

// ---------------------------------------------------------------------------
// 规则设置（`rule.py::rule_callback` / `rule_new_callback`）
// ---------------------------------------------------------------------------

/// 规则输入等待窗口（原版 `tg_listen` 默认 60 秒）。
const RULE_INPUT_TIMEOUT: Duration = Duration::from_secs(60);

fn chat_kind_of(msg: &grammers_client::message::Message) -> ChatKind {
    match msg.peer_id().kind() {
        PeerKind::User => ChatKind::Private,
        PeerKind::Chat => ChatKind::Group,
        PeerKind::Channel => ChatKind::Channel,
    }
}

/// 发提示并等待该会话的下一条消息（对应原版 `tg_listen`）。
async fn listen_for_text(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    prompt: &str,
) -> Option<String> {
    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let rx = state.register_pending_input(chat_id);
    let _ = msg.reply(parsed_input(state, prompt)).await;
    match tokio::time::timeout(RULE_INPUT_TIMEOUT, rx).await {
        Ok(Ok(text)) => {
            let text = text.trim();
            if text == "/cancel" {
                None
            } else {
                Some(text.to_string())
            }
        }
        _ => {
            state.clear_pending_input(chat_id);
            None
        }
    }
}

/// `rule_callback`：查看 / 编辑 / 删除。
async fn rule_setting(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    sender_id: i64,
    action: Option<&str>,
    name: Option<&str>,
) -> Result<()> {
    let owner = owner_of(state, sender_id);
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
            let Some(value) = listen_for_text(state, msg, &prompt).await else {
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
            if let Some(rule) = config.rules.iter_mut().find(|rule| rule.name.as_deref() == Some(name)) {
                rule.url = Some(url);
            }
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

/// `rule_new_callback`：依次询问名称与 URL，校验后落盘。
async fn rule_new_callback(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    sender_id: i64,
) -> Result<()> {
    let prompt = lang_or!(state, "rule_new_name_prompt", "请发送规则名称，发送 /cancel 取消");
    let Some(name) = listen_for_text(state, msg, &prompt).await else {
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
    let Some(value) = listen_for_text(state, msg, &prompt).await else {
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

/// 执行配置重载。`save=true` 对应原版 `CONFIG.reload(CONFIG_PATH, True)`
/// （先落盘再读回）；`false` 为丢弃内存改动重新读文件。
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
        // 没有配置路径时无文件可读——按原版「reload 失败」处理。
        None => false,
    }
}

// ---------------------------------------------------------------------------
// 配置浏览（`/panel` → 「⚙️ 配置管理」）
// 对应原版 `selector.py::ConfigSelector` + `curd.py` 的 `del_cfg_page` / `set_cfg_page`
// ---------------------------------------------------------------------------

/// 当前配置的**原始映射**（配置浏览全部基于它，对应原版 `CONFIG.raw()`）。
fn raw_config(state: &Arc<AppState>) -> serde_yaml::Value {
    serde_yaml::Value::Mapping(state.config().raw_config().cloned().unwrap_or_default())
}

/// 把消息编辑成配置浏览页（原版 `edit_text(..., parse_mode=MARKDOWN)`）。
async fn edit_config_page(
    state: &Arc<AppState>,
    msg: &grammers_client::message::Message,
    page: &crate::query::config_selector::ConfigPage,
) -> Result<()> {
    msg.edit(parsed_input(state, &page.text).reply_markup(markup_from_buttons(&page.board)))
        .await
        .map_err(crate::Error::from)
}

/// 编辑成错误文案（原版 `err_text = lang.error + f" `{e}`"`）。
///
/// 已知差异：原版会带上 `call.message.reply_markup` 保留原键盘；grammers 读不到当前
/// markup，这里退化为纯文本（该分支只在路径非法时触发）。
async fn edit_config_error(state: &Arc<AppState>, msg: &grammers_client::message::Message, err: &str) -> Result<()> {
    let text = format!("{}{}", lang_or!(state, "error", "❌发生错误:"), err);
    if text == msg.text() {
        return Ok(());
    }
    msg.edit(parsed_input(state, &format!("{text} `{err}`")))
        .await
        .map_err(crate::Error::from)
}

/// `CfgPage`：配置浏览翻页（对应 `ConfigSelector.update_from_callback`）。
async fn cfg_page(state: &Arc<AppState>, msg: &grammers_client::message::Message, page: i64) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::page(&state.language(), &raw, msg.text(), page) {
        Ok(page) => edit_config_page(state, msg, &page).await,
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// `CfgContent`：进入子项（对应 `ConfigSelector.accept`）。
async fn cfg_content(state: &Arc<AppState>, msg: &grammers_client::message::Message, index: usize) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::accept(&state.language(), &raw, msg.text(), &index.to_string()) {
        Ok(page) => edit_config_page(state, msg, &page).await,
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// `CfgComeback`：返回上一级（对应 `ConfigSelector.come_back`）。
async fn cfg_comeback(state: &Arc<AppState>, msg: &grammers_client::message::Message) -> Result<()> {
    let raw = raw_config(state);
    match crate::query::config_selector::come_back(&state.language(), &raw, msg.text()) {
        Ok(Some(page)) => edit_config_page(state, msg, &page).await,
        // 已在根：原版直接 return，不动消息。
        Ok(None) => Ok(()),
        Err(err) => edit_config_error(state, msg, &err).await,
    }
}

/// `CfgDel`：删除当前配置项（对应 `curd.del_cfg_page`）。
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

/// `CfgEdit`：修改当前配置项（对应 `curd.set_cfg_page`）。
///
/// 发出 `set_value2` 提示后等待该会话的**下一条消息**（60 秒超时，`/cancel` 取消），
/// 收到值后执行 `/set <path> <value>`（只改内存，落盘由「保存并重载」负责）。
async fn cfg_edit(client: &Client, state: &Arc<AppState>, msg: &grammers_client::message::Message) -> Result<()> {
    let lang = state.language();
    let Some(path) = crate::query::config_selector::delete_target(&lang, msg.text()) else {
        return Ok(());
    };
    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let receiver = state.register_pending_input(chat_id);

    // 原版：`b = await call.message.reply(lang.set_value2)`（新消息，不是编辑原页）。
    let prompt = lang
        .get_or("set_value2", "⏳ 请在60秒内输入新的值，按 /cancel 取消")
        .to_string();
    let Some(peer) = msg.peer_ref().await.ok().flatten() else {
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
                // 原版：`await b.delete(revoke=True); return`（配置页保留）。
                let _ = sent.delete().await;
                return Ok(());
            }
            let text = crate::command::impls::crud::execute_cmd(state, &format!("/set {path} {value}"), true);
            let board = crate::query::config_selector::result_board(&lang);
            // 原版：删掉配置页与提示消息，再新发一条结果。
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
        // 超时（或等待通道被丢弃）：原版回复 `lang.timeout1`。
        _ => msg
            .edit(parsed_input(
                state,
                lang.get_or("timeout1", "🗑️操作超时，接收器资源已丢弃"),
            ))
            .await
            .map_err(crate::Error::from),
    }
}

/// 原版 `lang_callback`：执行 `/set translation.lang <code>`、刷新语言包，/// 成功时附「重载配置」按钮。
async fn lang_callback(state: &Arc<AppState>, message: &grammers_client::message::Message, code: &str) -> Result<()> {
    let cmd = format!("/set translation.lang {}", code);
    let mut text = crate::command::impls::crud::execute_cmd(state, &cmd, true);

    // 刷新语言包（原版 refresh_lang 的逐字段覆盖语义）。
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

/// 重绘脚本选择器（对照 `ScriptSelector.update_from_callback`，文本保持不变）。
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

/// 显示脚本选择器初始页（对照 `ScriptSelector.update`；从排序页转入时用）。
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

/// 重绘多选后端选择器（对照 `SlaveMultiSelector.update_from_callback`）。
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

/// 选择器阶段结束后的邀请推进。
///
/// 对应原版三处回调里重复出现的
/// `await call.message.delete(revoke=True); await Invite().invite(target)`：
/// 删掉选择器消息，再回深链键盘并建会话。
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

/// 把选择器缓存落到请求上：排序 → 测项 → 后端。
///
/// 对应原版 `ScriptSelector.ok` 里的 `sort_str` / `merge_items` / `set_slave` 三步。
/// 邀请流程（`invite_pass`）也用同一套，避免两处漂移。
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

/// 选完后端后的共用推进（原版 `SlaveSelector.accept` / `SlaveMultiSelector.ok` 尾部）：
/// 有排序且有选中脚本 → 提交；有排序无脚本 → 脚本页；无排序 → 排序页。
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
        // 原版 `"invite" in msg_cache` → 删选择器消息 + `Invite().invite(target)`。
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

/// 脚本预设（原版 `ScriptPresetController.apply_items`）：合并选中项后直接提交。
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

/// 提交入口（原版 `ScriptSelector.ok` → `submit.submit_chat`）：
/// 用缓存里的请求合并排序/测项/后端 → 删除选择器消息 → 发回执（含实时/停止键盘）→
/// 起后台任务编辑回执。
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
    let config = state.config();
    let lang = state.language();

    // 排序 / 测项 / 后端：与邀请流程共用同一套落地逻辑。
    apply_selection_cache(&cache, &mut request, &config);

    if request.task.messageID.is_none() || request.task.chatID.is_none() {
        let text = lang.get("parse_task_name").unwrap_or("").to_string();
        let _ = msg.edit(parsed_input(state, &text)).await;
        return Ok(());
    }

    // 删除选择器消息（原版 `call.message.delete(revoke=True)`）。
    let _ = msg.delete().await;

    let chat_id = msg.peer_id().bot_api_dialog_id_unchecked();
    let target_id = msg.reply_to_message_id().unwrap_or_else(|| msg.id());
    let text = submission_text(&lang, &request);
    let buttons = submission_keyboard(&lang, &request);
    let input = parsed_input(state, &text)
        .reply_markup(markup_from_buttons(&buttons))
        .reply_to(Some(target_id));
    let Some(peer) = msg.peer_ref().await.ok().flatten() else {
        warn!(chat_id, "回执发送失败：无法解析 peer");
        return Ok(());
    };
    let sent = client.send_message(peer, input).await.map_err(crate::Error::from)?;

    state.remove_selection_cache(key);
    let job_state = Arc::clone(state);
    let job_client = client.clone();
    let bot_msg_id = sent.id();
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

/// Python `str(set)` 的近似（排序后渲染；原版集合迭代序不定）。
fn python_set_repr(set: &std::collections::BTreeSet<String>) -> String {
    if set.is_empty() {
        return "set()".to_string();
    }
    let inner = set.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    format!("{{{inner}}}")
}

/// 编辑/发送文本时同样按 `app.parse_mode` 解析
/// （原版 `call.message.edit_text(...)` / `send_message(...)` 都走全局 parse_mode）。
fn parsed_input(state: &AppState, text: &str) -> InputMessage {
    let (plain, entities) = crate::telegram::parse_plain(text, crate::telegram::resolve_parse_mode(&state.config()));
    InputMessage::new().text(plain).fmt_entities(entities)
}

/// 原样重写当前消息的文本：**保留已有实体**。
///
/// grammers 没有「只改键盘」的接口，只能用「同文本 + 空 markup」重写；
/// 若把 `msg.text()` 当纯文本发出去，原有的等宽/加粗就丢了。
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
