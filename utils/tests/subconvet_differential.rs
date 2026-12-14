//! Checks subscription parsing and exported content against saved examples.
#![allow(clippy::panic)]

use koipy_core::config::to_canonical_json;
use koipy_core::subconvet::parsers::{ParseError, SubscriptionParser, parse_line};
use serde_yaml::{Mapping, Value};
use sha2::{Digest, Sha256};

const LINES: &str = include_str!("../../tests/fixtures/subscription_lines.txt");
const DOCS: &str = include_str!("../../tests/fixtures/subscription_docs.json");
const BASELINE: &str = include_str!("../../tests/fixtures/subconvet_parsers_baseline.json");

fn baseline() -> serde_json::Value {
    serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("基线必须可解析: {e}"))
}

fn baseline_field(name: &str) -> String {
    baseline()
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线缺少字段 {name}"))
        .to_string()
}

fn canonical(value: &Value) -> String {
    to_canonical_json(value).unwrap_or_else(|e| panic!("规范化 JSON 失败: {e}"))
}

fn error_kind(error: &ParseError) -> &'static str {
    match error {
        ParseError::NotMatched(_) => "not_matched",
        ParseError::Invalid(_) => "invalid",
    }
}

fn proxy_value(proxy: &Mapping) -> Value {
    Value::Mapping(proxy.clone())
}

/// Collects parsed lines in the format used by the test fixtures.
fn rust_lines_result() -> Value {
    let mut out = Vec::new();
    for raw in LINES.split('\n') {
        if raw.trim().is_empty() {
            continue;
        }
        let mut entry = Mapping::new();
        entry.insert(Value::String("input".to_string()), Value::String(raw.to_string()));
        match parse_line(raw) {
            Ok(proxy) => {
                entry.insert(Value::String("ok".to_string()), Value::Bool(true));
                entry.insert(Value::String("proxy".to_string()), proxy_value(&proxy));
            }
            Err(error) => {
                entry.insert(Value::String("ok".to_string()), Value::Bool(false));
                entry.insert(
                    Value::String("kind".to_string()),
                    Value::String(error_kind(&error).to_string()),
                );
            }
        }
        out.push(Value::Mapping(entry));
    }
    Value::Sequence(out)
}

/// 逐文档解析。
fn rust_docs_result() -> Value {
    let docs: serde_json::Value = serde_json::from_str(DOCS).unwrap_or_else(|e| panic!("文档 fixture 必须可解析: {e}"));
    let mut out = Vec::new();

    for doc in docs.as_array().unwrap_or(&Vec::new()) {
        let name = doc.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        let text = doc.get("text").and_then(|v| v.as_str()).unwrap_or_default();
        let strict = doc.get("strict").and_then(|v| v.as_bool()).unwrap_or(false);

        let mut entry = Mapping::new();
        entry.insert(Value::String("name".to_string()), Value::String(name.to_string()));

        match SubscriptionParser::new(strict).parse_document(text) {
            Ok(document) => {
                entry.insert(Value::String("ok".to_string()), Value::Bool(true));
                entry.insert(
                    Value::String("proxies".to_string()),
                    Value::Sequence(document.proxies.iter().map(proxy_value).collect()),
                );
                entry.insert(Value::String("metadata".to_string()), Value::Mapping(document.metadata));
                entry.insert(
                    Value::String("comments".to_string()),
                    Value::Sequence(document.comments.iter().map(|c| Value::String(c.clone())).collect()),
                );
            }
            Err(error) => {
                entry.insert(Value::String("ok".to_string()), Value::Bool(false));
                entry.insert(
                    Value::String("kind".to_string()),
                    Value::String(error_kind(&error).to_string()),
                );
            }
        }
        out.push(Value::Mapping(entry));
    }
    Value::Sequence(out)
}

#[test]
fn fixtures_match_the_baseline_hashes() {
    assert_eq!(
        format!("{:x}", Sha256::digest(LINES.as_bytes())),
        baseline_field("lines_sha256"),
        "subscription_lines.txt 与基线不一致，请重新生成基线"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(DOCS.as_bytes())),
        baseline_field("docs_sha256"),
        "subscription_docs.json 与基线不一致，请重新生成基线"
    );
}

#[test]
fn line_parsing_matches_python() {
    let expected = baseline_field("lines");
    let actual = canonical(&rust_lines_result());
    if actual != expected {
        let expected_json: serde_json::Value = serde_json::from_str(&expected).unwrap_or_else(|e| panic!("{e}"));
        let actual_json: serde_json::Value = serde_json::from_str(&actual).unwrap_or_else(|e| panic!("{e}"));
        let expected_list = expected_json.as_array().cloned().unwrap_or_default();
        let actual_list = actual_json.as_array().cloned().unwrap_or_default();
        let mut diffs = Vec::new();
        for (index, (left, right)) in expected_list.iter().zip(actual_list.iter()).enumerate() {
            if left != right {
                diffs.push(format!(
                    "#{index}\n  输入: {}\n  Python: {left}\n  Rust  : {right}",
                    left.get("input").and_then(|v| v.as_str()).unwrap_or("?")
                ));
            }
        }
        panic!(
            "{} 条不一致（共 {} 条）:\n{}",
            diffs.len(),
            expected_list.len(),
            diffs.join("\n")
        );
    }
}

#[test]
fn document_parsing_matches_python() {
    let expected = baseline_field("docs");
    let actual = canonical(&rust_docs_result());
    assert_eq!(actual, expected, "整份订阅文档的解析结果与 Python 基线不一致");
}

/// Checks the exact output bytes including leading comments.
#[test]
fn converted_output_matches_python() {
    let docs: serde_json::Value = serde_json::from_str(DOCS).unwrap_or_else(|e| panic!("{e}"));
    let mut out = Vec::new();
    for doc in docs.as_array().unwrap_or(&Vec::new()) {
        let name = doc["name"].as_str().unwrap_or_default();
        let text = doc["text"].as_str().unwrap_or_default();
        let strict = doc["strict"].as_bool().unwrap_or(false);
        let produced = koipy_core::subconvet::convert(text, "ClashMeta", strict).unwrap_or_default();
        let mut entry = Mapping::new();
        entry.insert(Value::String("name".to_string()), Value::String(name.to_string()));
        entry.insert(Value::String("text".to_string()), Value::String(produced));
        out.push(Value::Mapping(entry));
    }
    assert_eq!(
        canonical(&Value::Sequence(out)),
        baseline_field("converted"),
        "转换输出与 Python 基线不一致"
    );
}

/// Checks that only structured documents retain comments.
#[test]
fn comments_only_from_structured_documents() {
    let docs: serde_json::Value = serde_json::from_str(DOCS).unwrap_or_else(|e| panic!("{e}"));
    let by_name = |name: &str| -> String {
        docs.as_array()
            .unwrap_or(&Vec::new())
            .iter()
            .find(|d| d["name"].as_str() == Some(name))
            .and_then(|d| d["text"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let parser = SubscriptionParser::new(false);
    let structured = parser
        .parse_document(&by_name("clash-json-passinfo"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        structured.comments,
        vec!["#!PASS-INFO second-token".to_string(), "#!NINJA-FLAG abc".to_string()]
    );
    let line_based = parser
        .parse_document(&by_name("multiline-passinfo"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(line_based.comments.is_empty());
}

#[test]
fn corpus_covers_every_supported_protocol() {
    // 防止 fixture 退化成只测一两种协议。
    let mut seen = std::collections::BTreeSet::new();
    for raw in LINES.split('\n') {
        if raw.trim().is_empty() {
            continue;
        }
        if let Ok(proxy) = parse_line(raw)
            && let Some(Value::String(ty)) = proxy.get(Value::String("type".to_string()))
        {
            seen.insert(ty.clone());
        }
    }
    for expected in [
        "ss",
        "ssr",
        "vmess",
        "vless",
        "trojan",
        "hysteria2",
        "hysteria",
        "tuic",
        "anytls",
        "x365",
        "miu",
        "socks5",
        "http",
        "wireguard",
    ] {
        assert!(seen.contains(expected), "语料缺少协议 {expected}，实际覆盖: {seen:?}");
    }
}
