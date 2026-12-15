//! Builds keyboards for listing, inspecting, and creating rules.

use koipy_core::config::model::Rule;
use koipy_core::localization::LanguagePack;

use super::api::Api;
use super::callback_uri::build_from_api;
use super::keyboard::{InlineButton, PageLang, page_frame};

/// `ADMIN_CODE`：管理员视角的公共所有者。
pub const ADMIN_CODE: i64 = 0;

/// 不允许被自定义规则占用的内置名。
pub const BUILDIN_RULES: &[&str] = &["analyze", "full", "test", "speed", "ping", "re"];

fn t(lang: &LanguagePack, key: &str, fallback: &str) -> String {
    lang.get(key)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

fn close_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_close", "❌关闭页面"), Api::RULE_CLOSE)
}

/// `show_rule_keybord`：按 owner 过滤后的规则名（管理员见全部）。
pub fn visible_rule_names(rules: &[Rule], owner: i64) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| owner == ADMIN_CODE || rule.owner.unwrap_or(-1) == owner)
        .filter_map(|rule| rule.name.clone())
        .collect()
}

/// `rule_page_update`：分页内容按钮 + 末行关闭。
pub fn rule_list_board(lang: &LanguagePack, names: &[String], page: i64) -> Vec<Vec<InlineButton>> {
    let mut board = page_frame(
        &PageLang::from_pack(lang),
        Api::RULE_SETTING_PAGE,
        Api::RULE_SETTING,
        names,
        "",
        page,
        5,
        1,
        Some(names),
    );
    if names.is_empty() {
        board.clear();
    }
    board.push(vec![
        InlineButton::localized(&t(lang, "rule16", "➕新建规则"), Api::RULE_NEW),
        close_button(lang),
    ]);
    board
}

pub fn rule_command_board(lang: &LanguagePack, names: &[String]) -> Vec<Vec<InlineButton>> {
    rule_list_board(lang, names, 1)
}

/// `rule_callback` 纯查看分支：返回 / 编辑 / 删除 + 关闭。
pub fn rule_detail_board(lang: &LanguagePack, name: &str, page: i64) -> Vec<Vec<InlineButton>> {
    let page_text = page.to_string();
    vec![
        vec![
            InlineButton::localized(
                &t(lang, "b_comeback", "🔙 返回上一层"),
                build_from_api(Api::RULE_SETTING_PAGE, &[("page", page_text.as_str())]),
            ),
            InlineButton::localized(
                &t(lang, "b_edit_rule_url", "✏️修改URL"),
                build_from_api(Api::RULE_SETTING, &[("action", "edit"), ("name", name)]),
            ),
            InlineButton::localized(
                &t(lang, "b_del_rule", "🗑️删除规则"),
                build_from_api(Api::RULE_SETTING, &[("action", "del"), ("name", name)]),
            ),
        ],
        vec![close_button(lang)],
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]

    use super::*;
    use koipy_core::config::model::KoiConfig;

    fn pack() -> LanguagePack {
        crate::state::builtin_language()
    }

    #[test]
    fn list_board_uses_rule_callbacks() {
        // 超过一页（5 行）才会出现分页按钮。
        let names: Vec<String> = (1..=6).map(|i| format!("r{i}")).collect();
        let board = rule_list_board(&pack(), &names, 1);
        let flat: Vec<&InlineButton> = board.iter().flatten().collect();
        assert!(flat.iter().any(|b| b.callback_data.contains("name=r1")), "{flat:?}");
        assert!(flat.iter().any(|b| b.callback_data.contains("page=")), "{flat:?}");
        assert_eq!(board.last().unwrap()[1].callback_data, Api::RULE_CLOSE);
    }

    #[test]
    fn empty_menu_has_create_and_close() {
        let board = rule_command_board(&pack(), &[]);
        assert_eq!(board.len(), 1);
        assert_eq!(board[0][0].callback_data, Api::RULE_NEW);
        assert_eq!(
            super::super::router::route_str(&board[0][1].callback_data),
            super::super::router::CallbackRoute::RuleClose
        );
    }

    #[test]
    fn command_board_has_new_rule_button() {
        let board = rule_command_board(&pack(), &["r1".to_string()]);
        assert_eq!(board.last().unwrap()[0].callback_data, Api::RULE_NEW);
    }

    #[test]
    fn detail_board_carries_actions_and_name() {
        let board = rule_detail_board(&pack(), "my rule", 2);
        let datas: Vec<&str> = board[0].iter().map(|b| b.callback_data.as_str()).collect();
        assert!(
            datas.iter().any(|d| d.contains("action=edit") && d.contains("my+rule")),
            "{datas:?}"
        );
        assert!(datas.iter().any(|d| d.contains("action=del")), "{datas:?}");
        assert!(datas.iter().any(|d| d.contains("page=2")), "{datas:?}");
    }

    #[test]
    fn admin_sees_all_rules() {
        let config = KoiConfig::from_yaml_str("rules:\n- name: a\n  owner: 11\n- name: b\n  owner: 22\n").unwrap();
        assert_eq!(visible_rule_names(&config.rules, ADMIN_CODE), vec!["a", "b"]);
        assert_eq!(visible_rule_names(&config.rules, 11), vec!["a"]);
    }
}
