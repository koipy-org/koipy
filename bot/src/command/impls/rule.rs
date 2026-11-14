//! `/rule` `/new` `/remove` —— 订阅规则管理。对应 Python `rule.py` 的消息指令部分。
//!
//! callback（翻页 / 编辑 / 删除按钮）与输入监听属 TG-04，本轮只移植消息指令。

use koipy_core::config::Rule;

use super::{getargs, lang_text, parse_url_simple};
use crate::command::{Action, ChatKind, MessageContext};
use crate::state::AppState;

/// 原版 `ADMIN_CODE`：管理员查看规则时使用的「公共所有者」。
const ADMIN_CODE: i64 = 0;
/// 原版 `BUILDIN_RULES`：不允许被自定义规则占用的内置名。
const BUILDIN_RULES: &[&str] = &["analyze", "full", "test", "speed", "ping", "re"];

/// `/rule` 与别名 `/new` —— 查看 / 新建 / 覆盖规则（原版 `new_show_sub`）。
pub fn rule_new(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    let sender_id = ctx.sender_id.unwrap_or(-1);
    let owner = owner_of(state, sender_id);

    if args.len() < 2 {
        let mut text = lang_text(state, "rule7");
        if text == lang_text(state, "rule8") {
            text.push_str(&format!("\n{}", lang_text(state, "help_rule")));
        }
        let names = crate::query::visible_rule_names(&state.config().rules, owner);
        let board = if names.is_empty() {
            // 原版列表为空时会 `None.append` 崩溃，这里退化为只有「新建规则」。
            vec![vec![crate::query::InlineButton::localized(
                &lang_text(state, "rule16"),
                crate::query::Api::RULE_NEW,
            )]]
        } else {
            crate::query::rule_command_board(&state.language(), &names)
        };
        return vec![Action::keyboard(text, board)];
    }

    let maybe_url = args[1].as_str();
    match parse_url_simple(maybe_url) {
        None => {
            // 不是 URL：当作规则名展示。
            let ruleinfo = print_rule(state, maybe_url, owner, ctx.chat_kind);
            if ruleinfo.is_empty() {
                // 原版提示 10 秒后自动删除（TG-05）。
                return vec![Action::plain(lang_text(state, "rule8"))];
            }
            vec![Action::plain(ruleinfo)]
        }
        Some(url) => {
            let rulename = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| crate::text_utils::generate_random_string(7));
            if BUILDIN_RULES.contains(&rulename.as_str()) {
                return vec![Action::plain(lang_text(state, "rule15"))];
            }

            let mut config = (*state.config()).clone();
            let text;
            match config
                .rules
                .iter()
                .position(|r| r.name.as_deref() == Some(rulename.as_str()))
            {
                Some(index) => {
                    // 覆盖只允许规则本人（原版比较的是发起者 ID，不是 owner 视角）。
                    if config.rules[index].owner == Some(sender_id) {
                        config.rules[index].url = Some(url);
                        text = format!("{}{}", lang_text(state, "rule5"), rulename);
                    } else {
                        return vec![Action::plain(lang_text(state, "rule9"))];
                    }
                }
                None => {
                    config.rules.push(Rule {
                        name: Some(rulename.clone()),
                        url: Some(url),
                        owner: Some(sender_id),
                        ..Rule::default()
                    });
                    text = format!("{}{}", lang_text(state, "rule4"), rulename);
                }
            }
            match state.commit_config(config) {
                Ok(()) => vec![Action::plain(text)],
                Err(err) => {
                    tracing::error!(error = %err, "规则保存失败");
                    vec![Action::plain(format!("{}{}", lang_text(state, "rule6"), rulename))]
                }
            }
        }
    }
}

/// `/remove <规则名...>` —— 删除规则（原版 `del_sub`）。
pub fn rule_remove(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    if args.len() < 2 {
        return vec![Action::plain(lang_text(state, "rule12"))];
    }
    let sender_id = ctx.sender_id.unwrap_or(-1);
    let owner = owner_of(state, sender_id);
    let await_remove = &args[1..];

    let mut config = (*state.config()).clone();
    let mut ok_list = Vec::new();
    let mut fail_list = Vec::new();
    for name in await_remove {
        let removable = config
            .rules
            .iter()
            .position(|r| r.name.as_deref() == Some(name.as_str()))
            .filter(|index| {
                let rule_owner = config.rules[*index].owner.unwrap_or(-1);
                owner == rule_owner || owner == ADMIN_CODE
            });
        match removable {
            Some(index) => {
                config.rules.remove(index);
                ok_list.push(name.clone());
            }
            None => fail_list.push(name.clone()),
        }
    }
    let saved = state.commit_config(config).is_ok();

    // 原版文本：`` `ok1` `ok2` ``（反引号包名单，` ` 分隔）
    let text1 = if saved {
        format!("{}{}", lang_text(state, "rule10"), backtick_list(&ok_list))
    } else {
        String::new()
    };
    let fail_source = if saved { fail_list.as_slice() } else { await_remove };
    let text2 = format!("{}{}", lang_text(state, "rule11"), backtick_list(fail_source));
    // 原版提示 20 秒后自动删除（TG-05）。
    vec![Action::plain(format!("{text1}\n\n{text2}"))]
}

/// `rule.py::print_rule`：规则详情；群聊里隐藏 URL（换成 `rule13`）。
pub(crate) fn print_rule(state: &AppState, rulename: &str, owner: i64, chat_kind: ChatKind) -> String {
    let config = state.config();
    let Some(rule) = config.rules.iter().find(|r| r.name.as_deref() == Some(rulename)) else {
        return String::new();
    };
    if rule.owner.unwrap_or(-1) != owner && owner != ADMIN_CODE {
        return lang_text(state, "rule3");
    }
    let mut text = format_rule(rule);
    if chat_kind != ChatKind::Private
        && let Some(url) = &rule.url
    {
        text = text.replace(url, &lang_text(state, "rule13"));
    }
    text
}

/// `Rule.__str__` 的等价实现。
fn format_rule(rule: &Rule) -> String {
    format!(
        "Rule.name: `{}`\nRule.url: `{}`\nRule.script: `{:?}`\nRule.slaveid: `{:?}`\nRule.runtime: `{:?}`\nRule.owner: `{:?}`",
        rule.name.as_deref().unwrap_or("None"),
        rule.url.as_deref().unwrap_or("None"),
        rule.script,
        rule.slaveid,
        rule.runtime,
        rule.owner,
    )
}

/// 管理员视角的 owner（原版 `owner = ID if ID not in admin else ADMIN_CODE`）。
pub(crate) fn owner_of(state: &AppState, sender_id: i64) -> i64 {
    if is_admin(state, sender_id) {
        ADMIN_CODE
    } else {
        sender_id
    }
}

fn is_admin(state: &AppState, sender_id: i64) -> bool {
    crate::filters::is_admin_actor(&state.config().admin, sender_id, None)
}

/// `"` + "` `".join(names) + `"`：反引号名单。
fn backtick_list(names: &[String]) -> String {
    if names.is_empty() {
        return "``".to_string();
    }
    format!("`{}`", names.join("` `"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::{AppState, builtin_language};
    use koipy_core::config::KoiConfig;

    fn ctx(sender: i64, text: &str) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(sender),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state_with_rules(yaml: &str) -> AppState {
        let config = KoiConfig::from_yaml_str(yaml).expect("配置解析失败");
        AppState::new(config, builtin_language())
    }

    fn only_text(actions: Vec<Action>) -> String {
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. })
            | Some(Action::ReplyEphemeral { text, .. })
            | Some(Action::ReplyKeyboard { text, .. }) => text,
            _ => panic!("必须产出一条回复"),
        }
    }

    #[test]
    fn rule_without_args_lists_saved_rules() {
        let st = state_with_rules("rules:\n  - name: myrule\n    url: https://a.b/c\n    owner: 2\n");
        let body = only_text(rule_new(&ctx(2, "/rule"), &st));
        assert!(body.contains("已保存的规则"), "应回复 rule7: {body}");
    }

    #[test]
    fn rule_with_name_shows_details_to_owner() {
        let st = state_with_rules("rules:\n  - name: myrule\n    url: https://a.b/c\n    owner: 2\n");
        let body = only_text(rule_new(&ctx(2, "/rule myrule"), &st));
        assert!(body.contains("Rule.name: `myrule`"), "实际: {body}");
        assert!(body.contains("https://a.b/c"), "实际: {body}");
    }

    #[test]
    fn rule_hides_url_from_non_owner() {
        let st = state_with_rules("rules:\n  - name: myrule\n    url: https://a.b/c\n    owner: 2\n");
        let body = only_text(rule_new(&ctx(3, "/rule myrule"), &st));
        assert!(
            body.contains("rule3") || body.contains("不是") || !body.contains("https://a.b/c"),
            "实际: {body}"
        );
        // owner 看不到别人的规则内容
        let other = only_text(rule_new(&ctx(3, "/rule myrule"), &st));
        assert!(!other.contains("https://a.b/c"));
    }

    #[test]
    fn rule_adds_new_rule_and_persists() {
        let dir = std::env::temp_dir().join(format!("koipy_rule_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录失败");
        let cfg_path = dir.join("config.yaml");
        std::fs::write(&cfg_path, "user: []\n").expect("写配置失败");
        let loaded = koipy_core::config::load_file(&cfg_path).expect("读配置失败");
        let st = AppState::new(loaded.config, builtin_language());
        st.set_config_path(cfg_path.clone());
        st.set_data_dir(dir.clone());

        let body = only_text(rule_new(&ctx(7, "/rule https://sub.example.com/link mysub"), &st));
        assert!(body.contains("mysub"), "实际: {body}");
        assert_eq!(st.config().rules.len(), 1);
        assert_eq!(st.config().rules[0].name.as_deref(), Some("mysub"));
        assert_eq!(st.config().rules[0].owner, Some(7));
        let on_disk = std::fs::read_to_string(&cfg_path).expect("读回失败");
        assert!(on_disk.contains("mysub"), "应已写盘: {on_disk}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rule_rejects_builtin_names() {
        let st = state_with_rules("rules: []\n");
        let body = only_text(rule_new(&ctx(7, "/rule https://sub.example.com/x test"), &st));
        assert!(body.contains("内部关键字"), "应回复 rule15: {body}");
    }

    #[test]
    fn rule_overwrite_only_by_owner() {
        let st = state_with_rules("rules:\n  - name: mine\n    url: https://old.example.com\n    owner: 2\n");
        // 非本人覆盖被拒
        let body = only_text(rule_new(&ctx(3, "/rule https://new.example.com mine"), &st));
        assert!(!body.contains("mine") || body.contains("rule9"), "实际: {body}");
        assert_eq!(st.config().rules[0].url.as_deref(), Some("https://old.example.com"));

        // 本人覆盖成功
        let body = only_text(rule_new(&ctx(2, "/rule https://new.example.com mine"), &st));
        assert!(body.contains("mine"), "实际: {body}");
        assert_eq!(st.config().rules[0].url.as_deref(), Some("https://new.example.com"));
    }

    #[test]
    fn remove_deletes_own_rules_only() {
        let st = state_with_rules(
            "rules:\n  - name: a\n    url: https://a.b\n    owner: 2\n  - name: b\n    url: https://c.d\n    owner: 3\n",
        );
        let body = only_text(rule_remove(&ctx(2, "/remove a b"), &st));
        assert!(body.contains("a"), "实际: {body}");
        let snapshot = st.config();
        let names: Vec<&str> = snapshot.rules.iter().filter_map(|r| r.name.as_deref()).collect();
        assert_eq!(names, vec!["b"]);
    }

    #[test]
    fn remove_without_args_replies_usage() {
        let st = state_with_rules("rules: []\n");
        let body = only_text(rule_remove(&ctx(2, "/remove"), &st));
        assert!(
            body.contains("rule12") || body.contains("使用") || body.contains("删除"),
            "实际: {body}"
        );
    }
}
