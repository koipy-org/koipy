//! `/lang` —— 语言切换。对应 Python `lang.py`。

use crate::command::{Action, MessageContext};
use crate::query::{Api, InlineButton};
use crate::state::AppState;

/// 展示当前语言与可选语言，并为每个语言渲染一个选择按钮
/// （对照原版 `lang_cmd`：callback = `Api.lang_select + code`）。
///
/// 语言清单来自 [`crate::telegram::available_languages`]，即原版
/// `SYS_CONFIG.translation.keys()` —— **总是包含内置的 `zh_CN` 与 `en_us`**，
/// 再叠加 `translation.resources` 里的自定义条目。此前直接遍历
/// `translation.resources`，配置里没写这两项时就只剩用户自定义的那一个。
///
/// 点击后的处理（执行 `/set translation.lang` + 重载确认按钮）由
/// telegram 层的 callback 路由完成（对应原版 `lang_callback`）。
pub fn lang(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let config = state.config();
    let current = &config.translation.lang;
    let current_text = state.language().text("current_lang", std::slice::from_ref(current));

    let base = state.resources_dir().or_else(|| state.data_dir()).unwrap_or_default();
    let languages = crate::telegram::available_languages(&config, &base);

    let buttons: Vec<Vec<InlineButton>> = languages
        .iter()
        .map(|(code, _)| vec![InlineButton::localized(code, format!("{}{}", Api::LANG_SELECT, code))])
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

        // `available_languages` 需要 base_dir 才能判内置 en-us 是否存在；
        // 用仓库根目录（resources/localization/en-us.yml 确实在那里）。
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let st = AppState::new(config, builtin_language());
        st.set_resources_dir(root);

        let actions = lang(&test_ctx(), &st);
        // TG-04：语言列表从正文迁移到内联按钮（每语言一个，callback=/api/lang?code=XX）
        let (text, buttons) = match actions.into_iter().next() {
            Some(Action::ReplyKeyboard { text, buttons, .. }) => (text, buttons),
            other => panic!("应产出带键盘的回复，实际 {other:?}"),
        };
        assert!(text.contains("当前语言：zh_CN"), "实际: {text}");
        let flat: Vec<&crate::query::InlineButton> = buttons.iter().flatten().collect();
        // 自定义资源（en_us/zh_cn）与内置条目（zh_CN、en_us）都在。
        assert!(
            flat.iter()
                .any(|b| b.text == "zh_cn" && b.callback_data == "/api/lang?code=zh_cn"),
            "应有自定义 zh_cn 按钮: {flat:?}"
        );
        assert!(
            flat.iter()
                .any(|b| b.text == "zh_CN" && b.callback_data == "/api/lang?code=zh_CN"),
            "应始终含内置 zh_CN 按钮: {flat:?}"
        );
        assert!(
            flat.iter()
                .any(|b| b.text == "en_us" && b.callback_data == "/api/lang?code=en_us"),
            "应始终含内置 en_us 按钮: {flat:?}"
        );
    }

    /// 回归守卫：配置里**完全没写** `translation.resources` 时，`/lang` 也必须给出
    /// 内置的 `zh_CN` 与 `en_us` 两个选项（原版 `SYS_CONFIG.translation` 的固有条目）。
    #[test]
    fn lang_falls_back_to_builtin_languages_when_unconfigured() {
        let mut config = KoiConfig::default();
        config.translation.lang = "zh_CN".to_string();
        assert!(config.translation.resources.is_empty(), "默认配置不应带自定义资源");

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let st = AppState::new(config, builtin_language());
        st.set_resources_dir(root);

        let (_, buttons) = match lang(&test_ctx(), &st).into_iter().next() {
            Some(Action::ReplyKeyboard { text, buttons, .. }) => (text, buttons),
            other => panic!("应产出带键盘的回复，实际 {other:?}"),
        };
        let codes: Vec<&str> = buttons.iter().flatten().map(|b| b.text.as_str()).collect();
        assert!(codes.contains(&"zh_CN"), "缺少内置 zh_CN: {codes:?}");
        assert!(codes.contains(&"en_us"), "缺少内置 en_us: {codes:?}");
    }

    fn test_ctx() -> MessageContext {
        MessageContext {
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
        }
    }
}
