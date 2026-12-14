//! Checks Markdown output and Telegram entity ranges.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use koipy_core::localization::markdown::{EntityKind, parse_markdown};
use serde_json::Value;
use sha2::{Digest, Sha256};

const CASES: &str = include_str!("../../tests/fixtures/markdown_cases.json");
const BASELINE: &str = include_str!("../../tests/fixtures/markdown_baseline.json");

fn parse(text: &str, what: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{what} 必须可解析: {e}"))
}

/// Serializes a text entity for comparison with expected output.
fn entity_json(entity: &koipy_core::localization::markdown::TextEntity) -> Value {
    let mut map = serde_json::Map::new();
    let type_name = match &entity.kind {
        EntityKind::Bold => "bold",
        EntityKind::Italic => "italic",
        EntityKind::Underline => "underline",
        EntityKind::Strike => "strike",
        EntityKind::Spoiler => "spoiler",
        EntityKind::Code => "code",
        EntityKind::Pre { .. } => "pre",
        EntityKind::Blockquote { .. } => "blockquote",
        EntityKind::TextUrl { .. } => "text_url",
        EntityKind::MentionName { .. } => "mention_name",
    };
    map.insert("type".to_string(), Value::String(type_name.to_string()));
    map.insert("offset".to_string(), Value::from(entity.offset));
    map.insert("length".to_string(), Value::from(entity.length));
    match &entity.kind {
        EntityKind::Pre { language } if !language.is_empty() => {
            map.insert("language".to_string(), Value::String(language.clone()));
        }
        EntityKind::Blockquote { collapsed: true } => {
            map.insert("collapsed".to_string(), Value::Bool(true));
        }
        EntityKind::TextUrl { url } => {
            map.insert("url".to_string(), Value::String(url.clone()));
        }
        _ => {}
    }
    Value::Object(map)
}

#[test]
fn baseline_input_not_drifted() {
    let digest = format!("{:x}", Sha256::digest(CASES.as_bytes()));
    let baseline = parse(BASELINE, "基线");
    assert_eq!(
        digest,
        baseline["input_sha256"].as_str().unwrap_or_default(),
        "markdown_cases.json 变了，请重新跑 oracle 生成基线"
    );
}

#[test]
fn markdown_matches_pyrogram() {
    let cases = parse(CASES, "用例");
    let baseline = parse(BASELINE, "基线");
    let case_list = cases["cases"].as_array().unwrap_or_else(|| panic!("用例必须是数组"));
    assert!(!case_list.is_empty(), "用例不能为空");

    for case in case_list {
        let name = case["name"].as_str().unwrap_or_default();
        let input = case["text"].as_str().unwrap_or_default();
        let expected = &baseline["cases"][name];
        assert!(!expected.is_null(), "[{name}] 基线里缺少该用例，请重新跑 oracle");

        let (text, entities) = parse_markdown(input, true);
        assert_eq!(
            text,
            expected["text"].as_str().unwrap_or_default(),
            "[{name}] 纯文本不一致"
        );

        let actual: Vec<Value> = entities.iter().map(entity_json).collect();
        let expected_entities = expected["entities"].as_array().cloned().unwrap_or_default();
        assert_eq!(
            Value::Array(actual),
            Value::Array(expected_entities),
            "[{name}] 实体列表与 pyrogram 基线不一致"
        );
    }
}
