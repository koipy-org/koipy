//! 配置浏览选择器（对应 Python `selector.py::ConfigSelector`）。
//!
//! 只做**纯逻辑**：路径提取、路径显示文本、条目渲染、分页键盘、进入子项、返回上一级。
//! 真正的 `edit_text` I/O 在 telegram 层（`callback.rs`），与其它选择器一致。
//!
//! 原版的非显而易见行为都如实复刻：
//! - `path_extract` 先按 `PATH_PATTERN`（整段即路径）匹配，否则按 `lang.cfg1` 前缀切分；
//! - 「返回上一层」是把消息文本改成父路径后**重新走一遍 accept**（索引不匹配 →
//!   渲染整层），因此父层总是回到**第 1 页**；
//! - 叶子项的键盘固定是 `[修改配置] / [删除配置] / [返回上一层, 关闭]`。

use serde_yaml::Value;

use koipy_core::localization::LanguagePack;
use koipy_core::parser::{YamlPathHandler, detect_type, validate_path};

use super::api::Api;
use super::keyboard::{ConfigButtonLabel, InlineButton, PageLang, page_frame};

/// 每页行数 / 列数（对应 `ConfigSelector.row` / `column`）。
pub const ROW: usize = 5;
pub const COLUMN: usize = 2;
/// 内容 callback 的分隔符（对应 `ConfigSelector.split`）。
pub const SPLIT: &str = "?c=";

/// 一页配置浏览内容（文本 + 键盘）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPage {
    pub text: String,
    pub board: Vec<Vec<InlineButton>>,
}

fn t(lang: &LanguagePack, key: &str, fallback: &str) -> String {
    lang.get_or(key, fallback).to_string()
}

/// 对应 `ConfigSelector.path_extract`。
///
/// 先按 `PATH_PATTERN`（整段就是路径，`^...$` 锚定、**不做 trim**）判定；
/// 否则按 `lang.cfg1`（`路径： `）切分，取其后第一行并 strip。
pub fn path_extract(lang: &LanguagePack, text: &str) -> Option<String> {
    // 对应 `re.search(r'^[$]...$', text)`：整段是路径，或路径 + 单个结尾换行
    // （Python 的 `$` 允许匹配末尾换行之前）。
    if validate_path(text).is_ok() {
        return Some(text.to_string());
    }
    if let Some(stripped) = text.strip_suffix('\n')
        && validate_path(stripped).is_ok()
    {
        return Some(stripped.to_string());
    }
    let marker = t(lang, "cfg1", "路径： ");
    if marker.is_empty() {
        return None;
    }
    let after = text.split(marker.as_str()).nth(1)?;
    let first_line = after.split('\n').next().unwrap_or("").trim();
    if first_line.is_empty() {
        None
    } else {
        Some(first_line.to_string())
    }
}

/// 对应 `_build_path_text`。
pub fn build_path_text(lang: &LanguagePack, path: &str) -> String {
    format!(
        "{}{}{}\n{}`/get {path}`\n{}`/set {path} <value>`",
        t(lang, "cfg2", ""),
        t(lang, "cfg1", "路径： "),
        path,
        t(lang, "get_value", "获取该配置的指令："),
        t(lang, "set_value", "设置该配置的指令："),
    )
}

/// 对应 `_render_items`：把当前层渲染成按钮标签（callback 仍按下标）。
pub fn render_items(parsed: &Value) -> Vec<String> {
    match parsed {
        Value::Sequence(items) => items
            .iter()
            .enumerate()
            .map(|(i, item)| ConfigButtonLabel::render(i, item))
            .collect(),
        Value::Mapping(map) => map
            .keys()
            .enumerate()
            .map(|(i, key)| ConfigButtonLabel::render(i, key))
            .collect(),
        _ => Vec::new(),
    }
}

fn close_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_close", "❌关闭页面"), Api::KEYBOARD_CLOSE)
}

fn comeback_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_comeback", "🔙 返回上一层"), Api::COMEBACK)
}

fn comeback2_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_comeback2", "🔙 返回预览"), format!("{}1", Api::CFG_PAGE))
}

fn edit_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_edit_conf", "✏️修改配置"), Api::CFG_EDIT)
}

fn del_button(lang: &LanguagePack) -> InlineButton {
    InlineButton::localized(&t(lang, "b_del_conf", "🗑️删除配置"), Api::CFG_DEL)
}

/// `[返回预览, 重载确认]`（对应 `del_cfg_page` / `set_cfg_page` 的收尾键盘）。
pub fn result_board(lang: &LanguagePack) -> Vec<Vec<InlineButton>> {
    vec![vec![
        comeback2_button(lang),
        InlineButton::localized(&t(lang, "b_reload_conf", "🔄重载配置"), Api::CFG_RELOAD_PAGE),
    ]]
}

/// 从 `raw` 取 `path` 的值。
fn value_at(raw: &Value, path: &str) -> Result<Value, String> {
    let handler = YamlPathHandler::from_value(raw.clone()).map_err(|e| e.to_string())?;
    handler.get_value(path).cloned().map_err(|e| e.to_string())
}

/// 分页键盘（内容按钮 + `Close`），对应 `update_from_callback` / `send_value` 的 list/dict 分支。
fn list_board(lang: &LanguagePack, parsed: &Value, page: i64, with_comeback: bool) -> Vec<Vec<InlineButton>> {
    let ct = render_items(parsed);
    let call_content: Vec<String> = (0..ct.len()).map(|i| i.to_string()).collect();
    let mut board = page_frame(
        &PageLang::from_pack(lang),
        Api::CFG_PAGE,
        Api::CFG_CT,
        &ct,
        SPLIT,
        page,
        ROW,
        COLUMN,
        Some(&call_content),
    );
    let mut tail = Vec::new();
    if with_comeback {
        tail.push(comeback_button(lang));
    }
    tail.push(close_button(lang));
    board.push(tail);
    board
}

/// 渲染一个值（对应 `send_value`）：列表/字典 → 翻页；标量 → 叶子页。
fn render_value(lang: &LanguagePack, value: &Value, path: &str) -> ConfigPage {
    let text = build_path_text(lang, path);
    if matches!(value, Value::Sequence(_) | Value::Mapping(_)) {
        return ConfigPage {
            text,
            board: list_board(lang, value, 1, true),
        };
    }
    let type_text = detect_type(value).as_display();
    let text = format!(
        "{text}\n{} `{type_text}`\n{} `{}`",
        t(lang, "type", "类型："),
        t(lang, "value", "值："),
        py_str(value)
    );
    ConfigPage {
        text,
        board: vec![
            vec![edit_button(lang)],
            vec![del_button(lang)],
            vec![comeback_button(lang), close_button(lang)],
        ],
    }
}

/// Python `str(value)`（叶子项的 `f"{_v}"`）。
fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other)
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default(),
    }
}

/// 配置浏览翻页（对应 `update_from_callback`）。
///
/// `page_num == 1` 且消息文本含 `lang.panel`（即从 `/panel` 进来的第一跳）时从根开始；
/// 否则从当前消息文本里提取路径。
pub fn page(lang: &LanguagePack, raw: &Value, message_text: &str, page_num: i64) -> Result<ConfigPage, String> {
    let panel = t(lang, "panel", "");
    let path = if page_num == 1 && !panel.is_empty() && message_text.contains(panel.as_str()) {
        YamlPathHandler::ROOT_PATH.to_string()
    } else {
        path_extract(lang, message_text).unwrap_or_else(|| YamlPathHandler::ROOT_PATH.to_string())
    };
    let parsed = value_at(raw, &path)?;
    if !matches!(parsed, Value::Sequence(_) | Value::Mapping(_)) {
        return Err("Invalid data type".to_string());
    }
    Ok(ConfigPage {
        text: build_path_text(lang, &path),
        board: list_board(lang, &parsed, page_num, false),
    })
}

/// 进入某个内容项（对应 `accept`）。
pub fn accept(lang: &LanguagePack, raw: &Value, message_text: &str, idx: &str) -> Result<ConfigPage, String> {
    let path = path_extract(lang, message_text).unwrap_or_else(|| YamlPathHandler::ROOT_PATH.to_string());
    let parsed = value_at(raw, &path)?;
    match parsed {
        Value::Sequence(items) => {
            let index: usize = idx.parse().map_err(|_| format!("Invalid index: {idx}"))?;
            let value = items.get(index).ok_or_else(|| format!("Index out of range: {idx}"))?;
            Ok(render_value(lang, value, &format!("{path}[{index}]")))
        }
        Value::Mapping(map) => {
            let keys: Vec<Value> = map.keys().cloned().collect();
            let matched = keys.iter().enumerate().find(|(i, _)| i.to_string() == idx);
            match matched {
                Some((_, key)) => {
                    let value = map.get(key).cloned().unwrap_or(Value::Null);
                    let base = path.strip_suffix('.').unwrap_or(&path);
                    let child = format!("{base}.{}", py_str(key));
                    Ok(render_value(lang, &value, &child))
                }
                // 索引不匹配（例如「返回上一层」的伪索引）：渲染整层。
                None => Ok(render_value(lang, &Value::Mapping(map), &path)),
            }
        }
        _ => Err("Invalid data type".to_string()),
    }
}

/// 返回上一级（对应 `come_back`）。
///
/// 已在根（`$.`）时返回 `Ok(None)`（原版直接 return，不改消息）。
pub fn come_back(lang: &LanguagePack, raw: &Value, message_text: &str) -> Result<Option<ConfigPage>, String> {
    let Some(path) = path_extract(lang, message_text) else {
        return Ok(None);
    };
    if path == YamlPathHandler::ROOT_PATH {
        return Ok(None);
    }
    // 校验路径有效（原版在这里会抛 YAMLPathError 并编辑错误文案）。
    value_at(raw, &path)?;
    let mut parent = path
        .rsplit_once('.')
        .map(|(head, _)| head.to_string())
        .unwrap_or_default();
    if parent == "$" {
        parent = YamlPathHandler::ROOT_PATH.to_string();
    }
    let value = value_at(raw, &parent)?;
    Ok(Some(render_value(lang, &value, &parent)))
}

/// `/del` 的路径（对应 `del_cfg_page`）：从消息文本里取当前路径。
pub fn delete_target(lang: &LanguagePack, message_text: &str) -> Option<String> {
    path_extract(lang, message_text)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::state::builtin_language;

    fn raw() -> Value {
        serde_yaml::from_str(
            "log-level: INFO\nslaveConfig:\n  slaves:\n    - id: s1\n      comment: 本地\n    - id: s2\n      comment: 远端\nrules:\n  - name: myrule\n    url: https://a.b/sub\n",
        )
        .expect("yaml")
    }

    #[test]
    fn path_extract_prefers_whole_text_then_prefix() {
        let lang = builtin_language();
        assert_eq!(path_extract(&lang, "$.slaveConfig").as_deref(), Some("$.slaveConfig"));
        // 正则锚定 `^...$` 且不 trim：带前后空白的整段**不**算路径（原版如此）
        assert_eq!(path_extract(&lang, "  $.a.b  "), None);
        // 末尾单个换行允许（Python `$` 的语义）
        assert_eq!(path_extract(&lang, "$.a.b\n").as_deref(), Some("$.a.b"));

        let text = build_path_text(&lang, "$.slaveConfig");
        assert_eq!(path_extract(&lang, &text).as_deref(), Some("$.slaveConfig"));
        assert_eq!(path_extract(&lang, "没有路径的文本"), None);
    }

    #[test]
    fn root_page_lists_top_level_keys() {
        let lang = builtin_language();
        let page = page(&lang, &raw(), "🧰 koipy控制面板", 1).expect("应渲染根页");
        // 内容按钮取 ConfigButtonLabel（顶层是标量/映射 → 标签就是键名）
        let texts: Vec<&str> = page.board.iter().flatten().map(|b| b.text.as_str()).collect();
        assert!(texts.contains(&"log-level"), "实际: {texts:?}");
        assert!(texts.contains(&"slaveConfig"), "实际: {texts:?}");
        assert!(texts.contains(&"rules"), "实际: {texts:?}");
        // 末行只有 Close（根页不加 ComeBack）
        let last = page.board.last().unwrap();
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].callback_data, Api::KEYBOARD_CLOSE);
    }

    #[test]
    fn accept_enters_mapping_and_list() {
        let lang = builtin_language();
        let text = build_path_text(&lang, "$.");
        // 顶层第 2 个键是 slaveConfig
        let page = accept(&lang, &raw(), &text, "1").expect("进入 slaveConfig");
        assert!(page.text.contains("$.slaveConfig"), "实际: {}", page.text);
        // 子层页有 ComeBack + Close
        let last = page.board.last().unwrap();
        assert_eq!(last.len(), 2);
        assert_eq!(last[0].callback_data, Api::COMEBACK);

        // 再进入 slaves[0]（值仍是映射 → 仍是子层页）
        let inner = accept(&lang, &raw(), &page.text, "0").expect("进入 slaves");
        assert!(inner.text.contains("$.slaveConfig.slaves"), "实际: {}", inner.text);
        let sub = accept(&lang, &raw(), &inner.text, "0").expect("进入 [0]");
        assert!(sub.text.contains("$.slaveConfig.slaves[0]"), "实际: {}", sub.text);
        assert_eq!(sub.board.last().unwrap()[0].callback_data, Api::COMEBACK);
        // 再进入 `id` → 叶子页：Edit / Del / ComeBack+Close
        let leaf = accept(&lang, &raw(), &sub.text, "0").expect("进入 id");
        assert!(leaf.text.contains("$.slaveConfig.slaves[0].id"), "实际: {}", leaf.text);
        assert_eq!(leaf.board.len(), 3);
        assert_eq!(leaf.board[0][0].callback_data, Api::CFG_EDIT);
        assert_eq!(leaf.board[1][0].callback_data, Api::CFG_DEL);
        // 叶子显示类型与值
        assert!(leaf.text.contains("类型："), "实际: {}", leaf.text);
        assert!(leaf.text.contains("s1"), "实际: {}", leaf.text);
    }

    #[test]
    fn come_back_renders_parent_at_page_one() {
        let lang = builtin_language();
        let leaf_text = build_path_text(&lang, "$.slaveConfig.slaves[0]");
        let parent = come_back(&lang, &raw(), &leaf_text).expect("应成功").expect("应有父层");
        // 原版 `path.rsplit(".", 1)[0]`：列表元素的「上一层」是它所属的映射（跳过列表名）。
        assert!(parent.text.contains("$.slaveConfig\n"), "实际: {}", parent.text);
        // 父层有 ComeBack + Close
        assert_eq!(parent.board.last().unwrap().len(), 2);
    }

    #[test]
    fn come_back_at_root_is_noop() {
        let lang = builtin_language();
        let text = build_path_text(&lang, "$.");
        assert!(come_back(&lang, &raw(), &text).expect("不应报错").is_none());
    }
}
