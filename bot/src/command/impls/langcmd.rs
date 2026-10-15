//! `/lang` —— 语言切换。对应 Python `lang.py`。

use crate::command::{Action, MessageContext};
use crate::query::{Api, InlineButton};
use crate::state::AppState;

/// 展示当前语言与可选语言，并为每个语言渲染一个选择按钮
/// （对照原版 `lang_cmd`：callback = `Api.lang_select + code`）。
///
/// 点击后的处理（执行 `/set translation.lang` + 重载确认按钮）由
/// telegram 层的 callback 路由完成（对应原版 `lang_callback`）。
pub fn lang(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let config = state.config();
    let current = &config.translation.lang;
    let current_text = state.language().text("current_lang", std::slice::from_ref(current));

    // 原版遍历 SYS_CONFIG.translation 的键；这里等价于 translation.resources 的键集。
    let mut languages: Vec<&String> = config.translation.resources.keys().collect();
    languages.sort();

    let buttons: Vec<Vec<InlineButton>> = languages
        .iter()
        .map(|code| vec![InlineButton::localized(code, format!("{}{}", Api::LANG_SELECT, code))])
        .collect();

    let text = format!("请选择语言/Please select a language: \n\n{current_text}");
    vec![Action::keyboard(text, buttons)]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;

    #[test]
    fn lang_lists_available_languages() {
        let mut config = KoiConfig::default();
        config.translation.lang = "zh_CN".to_string();
        config
            .translation
            .resources
            .insert("en_us".to_string(), "x.yml".to_string());
        config
            .translation
            .resources
            .insert("zh_cn".to_string(), "y.yml".to_string());

        let st = AppState::new(config, builtin_language());
        let ctx = MessageContext {
            chat_id: 1,
            sender_id: Some(1),
            sender_username: None,
            message_id: 1,
            text: "/lang".to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        };
        let actions = lang(&ctx, &st);
        // TG-04：语言列表从正文迁移到内联按钮（每语言一个，callback=/api/lang?code=XX）
        let (text, buttons) = match actions.into_iter().next() {
            Some(Action::ReplyKeyboard { text, buttons, .. }) => (text, buttons),
            other => panic!("应产出带键盘的回复，实际 {other:?}"),
        };
        assert!(text.contains("当前语言：zh_CN"), "实际: {text}");
        let flat: Vec<&crate::query::InlineButton> = buttons.iter().flatten().collect();
        assert!(
            flat.iter()
                .any(|b| b.text == "en_us" && b.callback_data == "/api/lang?code=en_us"),
            "应有 en_us 按钮: {flat:?}"
        );
        assert!(
            flat.iter()
                .any(|b| b.text == "zh_cn" && b.callback_data == "/api/lang?code=zh_cn"),
            "应有 zh_cn 按钮: {flat:?}"
        );
    }
}
