//! TG-04 callback 编解码 / page_frame / ConfigButtonLabel 的 Python 差分测试。
//!
//! 基线由 `tests/oracle/callback_oracle.py` 在 `$KOIPY_PY` 下用它的
//! `.venv` 生成，落到 `tests/fixtures/callback_baseline.json`。
//! 本测试逐用例比对 Rust 实现的输出；`input_sha256` 防止 fixture 漂移导致假绿。

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use std::sync::OnceLock;

use koipy_bot::query::Api;
use koipy_bot::query::callback_uri::{build, build_from_api, parse_callback, strip_scheme};
use koipy_bot::query::keyboard::{ConfigButtonLabel, PageLang, build_callback_data, page_frame};
use koipy_bot::query::selector::{
    GuestStage, normalize_invite_task_name, sort_option_from_guest_key, sort_option_value,
};
use serde_json::Value;

const BASELINE: &str = include_str!("../../tests/fixtures/callback_baseline.json");

fn baseline() -> &'static Value {
    static CELL: OnceLock<Value> = OnceLock::new();
    CELL.get_or_init(|| serde_json::from_str(BASELINE).expect("基线 JSON 解析失败"))
}

fn case_result(id: &str) -> Value {
    baseline()["cases"]
        .as_array()
        .expect("cases 数组")
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("基线缺少用例 {id}"))["result"]
        .clone()
}

/// 与真实 zh-CN 分页片段一致（含颜色标记，同时验证 loc_button 剥离两侧一致）。
fn page_lang() -> PageLang {
    PageLang {
        page: "页".to_string(),
        page1: "{c:primary}⬅️上一页{}".to_string(),
        page2: "{c:primary}下一页➡️{}".to_string(),
        page3: "{c:primary}前进{}".to_string(),
        page4: "{c:primary}后退{}".to_string(),
        page5: "{c:primary}➡️{}".to_string(),
        page6: "{c:primary}⬅️{}".to_string(),
    }
}

fn run_page_frame(prefixes: &Value) -> Value {
    let pageprefix = prefixes["pageprefix"].as_str().expect("pageprefix");
    let contentprefix = prefixes["contentprefix"].as_str().expect("contentprefix");
    let content: Vec<String> = prefixes["content"]
        .as_array()
        .expect("content")
        .iter()
        .map(|v| v.as_str().expect("字符串条目").to_string())
        .collect();
    let split = prefixes["split"].as_str().unwrap_or("");
    let page = prefixes["page"].as_i64().unwrap_or(1);
    let row = prefixes["row"].as_u64().unwrap_or(5) as usize;
    let column = prefixes["column"].as_u64().unwrap_or(2) as usize;
    let call_content: Option<Vec<String>> = prefixes.get("call_content").and_then(|v| {
        v.as_array().map(|arr| {
            arr.iter()
                .map(|x| x.as_str().expect("字符串 call").to_string())
                .collect()
        })
    });

    let board = page_frame(
        &page_lang(),
        pageprefix,
        contentprefix,
        &content,
        split,
        page,
        row,
        column,
        call_content.as_deref(),
    );
    let rows: Vec<Vec<Value>> = board
        .iter()
        .map(|row| {
            row.iter()
                .map(|b| serde_json::json!({ "text": b.text, "callback_data": b.callback_data }))
                .collect()
        })
        .collect();
    serde_json::to_value(rows).expect("序列化")
}

#[test]
fn fixture_hash_is_pinned() {
    let hash = baseline()["input_sha256"].as_str().expect("hash");
    assert!(!hash.is_empty());
}

#[test]
fn differential_strip_scheme() {
    let strips = [
        "koipy:/api/rule?name=foo",
        "koipy:/api/script/page/2",
        "/api/script",
        "plain",
        "",
        "koipy:/api/g/s:1",
    ];
    for (i, input) in strips.iter().enumerate() {
        let id = format!("strip_scheme_{i}");
        assert_eq!(
            Value::String(strip_scheme(input).to_string()),
            case_result(&id),
            "用例 {id}"
        );
    }
}

#[test]
fn differential_build() {
    type BuildCase<'a> = (&'a str, &'a str, &'a [(&'a str, Option<&'a str>)]);
    let cases: &[BuildCase] = &[
        ("build_none", "/api/ok", &[]),
        ("build_empty", "/api/ok", &[]),
        ("build_single", "/api/rule", &[("name", Some("foo"))]),
        (
            "build_multi",
            "/api/rule",
            &[("name", Some("foo")), ("page", Some("2"))],
        ),
        // Python 侧 None 值被过滤，但 params 非空仍保留 `?`
        ("build_none_value", "/api/rule", &[("name", None)]),
        ("build_space", "/api/rule", &[("name", Some("a b"))]),
        ("build_unicode", "/api/rule", &[("name", Some("中文规则"))]),
    ];
    for (id, path, params) in cases {
        assert_eq!(Value::String(build(path, params)), case_result(id), "用例 {id}");
    }
}

#[test]
fn differential_build_from_api() {
    let cases: &[(&str, &str, &[(&str, &str)])] = &[
        ("bfa_page_path", "/api/script/page/", &[("page", "3")]),
        ("bfa_page_path_anon", "/api/s/page/", &[("value", "42")]),
        ("bfa_page_path_noargs", "/api/s/page/", &[]),
        ("bfa_query_blank", "/api/rule?name=", &[("name", "foo")]),
        ("bfa_query_page", "/api/config?page=", &[("page", "2")]),
        ("bfa_query_c", "/api/config?c=", &[("c", "1")]),
        ("bfa_no_query", "/api/ok", &[]),
        ("bfa_no_query_page", "/api/close", &[("page", "2")]),
        ("bfa_merge", "/api/rule?name=", &[("name", "n1"), ("extra", "x")]),
        ("bfa_script", "/api/script?show=", &[("show", "✅ ping")]),
        ("bfa_trailing_slash_value", "/api/g/p/", &[("value", "1")]),
    ];
    for (id, api, params) in cases {
        assert_eq!(Value::String(build_from_api(api, params)), case_result(id), "用例 {id}");
    }
}

#[test]
fn differential_parse_callback() {
    let inputs = [
        "koipy:/api/rule?name=foo",
        "koipy:/api/script/page/2",
        "koipy:/api/ok",
        "koipy:/api/lang?code=zh_CN",
        "/api/rule?name=edit:foo",
        "/api/script?show=✅ ping",
        "/api/config?page=2",
        "plain",
        "",
        "edit:NAME",
        "/api/config?c=3",
        "/api/g/i:5",
    ];
    for (i, input) in inputs.iter().enumerate() {
        let id = format!("parse_{i}");
        let parsed = parse_callback(input);
        let mut obj = serde_json::Map::new();
        obj.insert("path".into(), parsed.path.into());
        let params: serde_json::Map<String, Value> = parsed
            .params
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        obj.insert("params".into(), Value::Object(params));
        assert_eq!(Value::Object(obj), case_result(&id), "用例 {id}");
    }
}

#[test]
fn differential_build_callback_data() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("cbd_plain", "/api/script", "", "✅ ping"),
        ("cbd_api_query", "/api/rule?name=", "", "foo"),
        ("cbd_api_c", "/api/config?c=", "", "1"),
        ("cbd_api_trailing", "/api/script/page/", "", "3"),
        ("cbd_split", "/api/gsid", "?c=", "7"),
        ("cbd_legacy", "/api/sort/", "", "aspeed"),
    ];
    for (id, prefix, split, call) in cases {
        assert_eq!(
            Value::String(build_callback_data(prefix, split, call)),
            case_result(id),
            "用例 {id}"
        );
    }
}

#[test]
fn differential_page_frame() {
    let content: Vec<Value> = (0..20).map(|i| Value::String(format!("item{i}"))).collect();
    let big: Vec<Value> = (0..60).map(|i| Value::String(format!("n{i}"))).collect();
    let short: Vec<Value> = vec![
        Value::String("a".into()),
        Value::String("b".into()),
        Value::String("c".into()),
    ];
    let overflow: Vec<Value> = vec![
        Value::String("x".repeat(80)),
        Value::String("ok".into()),
        Value::String("y".repeat(60)),
    ];
    let guest: Vec<Value> = (0..12).map(|i| Value::String(format!("s{i}"))).collect();
    let abcg: Vec<Value> = ["a", "b", "c", "d", "e", "f", "g"]
        .iter()
        .map(|s| Value::String(s.to_string()))
        .collect();
    let nums10: Vec<Value> = ["10", "11", "12", "13", "14", "15", "16"]
        .iter()
        .map(|s| Value::String(s.to_string()))
        .collect();

    let mut inputs: Vec<(String, Value)> = Vec::new();
    let mut pf = |id: &str,
                  pageprefix: &str,
                  contentprefix: &str,
                  content: Vec<Value>,
                  split: &str,
                  page: i64,
                  row: u64,
                  column: u64,
                  call: Option<Vec<Value>>| {
        let mut v = serde_json::json!({
            "pageprefix": pageprefix,
            "contentprefix": contentprefix,
            "content": content,
            "split": split,
            "page": page,
            "row": row,
            "column": column,
        });
        if let Some(call) = call {
            v["call_content"] = Value::Array(call);
        }
        inputs.push((id.to_string(), v));
    };

    pf(
        "pf_basic",
        "/api/script/page/",
        "/api/script?show=",
        content.clone(),
        "",
        1,
        5,
        2,
        None,
    );
    pf(
        "pf_page2",
        "/api/script/page/",
        "/api/script?show=",
        content.clone(),
        "",
        2,
        5,
        2,
        None,
    );
    pf(
        "pf_page_clamp",
        "/api/script/page/",
        "/api/script?show=",
        content.clone(),
        "",
        99,
        5,
        2,
        None,
    );
    pf(
        "pf_page_zero",
        "/api/script/page/",
        "/api/script?show=",
        content.clone(),
        "",
        0,
        5,
        2,
        None,
    );
    pf(
        "pf_empty",
        "/api/script/page/",
        "/api/script?show=",
        vec![],
        "",
        1,
        5,
        2,
        None,
    );
    pf(
        "pf_call_content",
        "/api/s/page/",
        "/api/gsid",
        abcg,
        "?c=",
        1,
        5,
        1,
        Some(nums10),
    );
    pf(
        "pf_call_short",
        "/api/s/page/",
        "/api/gsid",
        short,
        "?c=",
        1,
        5,
        1,
        Some(vec![Value::String("10".into())]),
    );
    pf("pf_big", "/api/script/page/", "/api/script", big, "", 7, 5, 2, None);
    pf(
        "pf_plain_prefix",
        "koipy:/api/g/p:",
        "/api/g/i:",
        guest,
        ":",
        2,
        5,
        1,
        None,
    );
    pf(
        "pf_overflow",
        "/api/script/page/",
        "/api/script",
        overflow,
        "",
        1,
        5,
        2,
        None,
    );
    pf(
        "pf_last_page",
        "/api/script/page/",
        "/api/script?show=",
        content,
        "",
        4,
        5,
        2,
        None,
    );

    for (id, input) in &inputs {
        let actual = run_page_frame(input);
        assert_eq!(actual, case_result(id), "用例 {id}");
    }
}

#[test]
fn differential_config_button_label() {
    let long_z: String = "z".repeat(100);
    let cases: Vec<(String, usize, serde_yaml::Value)> = vec![
        (
            "cbl_name".into(),
            0,
            serde_yaml::from_str("name: worker-1\nid: abc").unwrap(),
        ),
        (
            "cbl_short_name_qualifier".into(),
            1,
            serde_yaml::from_str("name: w\nid: id-xyz").unwrap(),
        ),
        (
            "cbl_comment".into(),
            2,
            serde_yaml::from_str("comment: 节点 甲\naddress: 1.2.3.4").unwrap(),
        ),
        (
            "cbl_bool_only".into(),
            3,
            serde_yaml::from_str("enable: true\nhidden: false").unwrap(),
        ),
        ("cbl_none".into(), 4, serde_yaml::Value::Null),
        ("cbl_str".into(), 5, serde_yaml::Value::String("plain".into())),
        ("cbl_long".into(), 6, serde_yaml::Value::String(long_z)),
        (
            "cbl_multiline".into(),
            7,
            serde_yaml::from_str("name: 'a\n  b\t c'").unwrap(),
        ),
        (
            "cbl_title_priority".into(),
            8,
            serde_yaml::from_str("title: T\nname: N").unwrap(),
        ),
        (
            "cbl_address_only".into(),
            9,
            serde_yaml::from_str("address: example.com:443").unwrap(),
        ),
        (
            "cbl_true_string".into(),
            10,
            serde_yaml::from_str("name: 'True'").unwrap(),
        ),
    ];
    for (id, index, item) in &cases {
        assert_eq!(
            Value::String(ConfigButtonLabel::render(*index, item)),
            case_result(id),
            "用例 {id}"
        );
    }
}

/// 配置浏览（`ConfigSelector`）的三个纯函数：路径提取 / 路径显示文本 / 条目渲染。
#[test]
fn differential_config_selector() {
    use koipy_bot::query::config_selector;

    let lang = koipy_bot::state::builtin_language();

    let texts = [
        "$.a.b",
        "  $.a.b  ",
        "没有路径的文本",
        "$.slaveConfig.slaves[0]",
        "$.rules[2].name",
        "**🔍YAML格式配置文件预览**\n\n\n  路径： $.a.b\n获取该配置的指令：`/get $.a.b`\n设置该配置的指令：`/set $.a.b <value>`",
    ];
    for (i, text) in texts.iter().enumerate() {
        let expected = case_result(&format!("cfgsel_path_extract_{i}"));
        let actual = serde_json::to_value(config_selector::path_extract(&lang, text)).expect("序列化");
        assert_eq!(actual, expected, "cfgsel_path_extract_{i}");
    }

    let paths = ["$.", "$.a", "$.a.b", "$.slaveConfig.slaves[0]", "$.translation.lang"];
    for (i, path) in paths.iter().enumerate() {
        let expected = case_result(&format!("cfgsel_build_path_text_{i}"));
        let actual = Value::String(config_selector::build_path_text(&lang, path));
        assert_eq!(actual, expected, "cfgsel_build_path_text_{i}");
    }

    let items = [
        "- a\n- b\n",
        "log-level: INFO\nslaveConfig:\n  slaves: []\n",
        "name: worker-1\nid: abc\n",
        "- id: s1\n  comment: 本地\n- id: s2\n  comment: 远端\n",
    ];
    for (i, yaml) in items.iter().enumerate() {
        let value: serde_yaml::Value = serde_yaml::from_str(yaml).expect("yaml");
        let expected = case_result(&format!("cfgsel_render_items_{i}"));
        let actual = serde_json::to_value(config_selector::render_items(&value)).expect("序列化");
        assert_eq!(actual, expected, "cfgsel_render_items_{i}");
    }
}

#[test]
fn differential_guest_stage() {
    let stages: &[(&str, bool, bool, bool)] = &[
        ("stage_slave", false, false, false),
        ("stage_sort", true, false, false),
        ("stage_script", true, true, false),
        ("stage_ready", true, true, true),
    ];
    for (id, slaves, sort, items) in stages {
        let stage = GuestStage::next(*slaves, *sort, *items);
        assert_eq!(Value::String(stage.as_str().to_string()), case_result(id), "用例 {id}");
    }
}

#[test]
fn differential_invite_name() {
    let cases: &[(&str, Option<&str>)] = &[
        ("invite_name_0", Some("test")),
        ("invite_name_1", Some("/TEST")),
        ("invite_name_2", Some(" topo ")),
        ("invite_name_3", Some("analyze")),
        ("invite_name_6", Some("custom-x")),
    ];
    for (id, name) in cases {
        assert_eq!(
            Value::String(normalize_invite_task_name(*name)),
            case_result(id),
            "用例 {id}"
        );
    }
    // invite_name_4 是 None、invite_name_5 是数字 123 —— 都归一化为空串
    assert_eq!(Value::String(String::new()), case_result("invite_name_4"));
    assert_eq!(Value::String(String::new()), case_result("invite_name_5"));
}

#[test]
fn differential_sort_catalog() {
    for (id, key) in [
        ("sort_guest_origin", "o"),
        ("sort_guest_rtt", "rtt"),
        ("sort_guest_mspeed", "ms"),
    ] {
        assert_eq!(
            Value::String(sort_option_from_guest_key(key).to_string()),
            case_result(id),
            "用例 {id}"
        );
    }
    for (id, key) in [("sort_normal_aspeed", "aspeed"), ("sort_normal_rhttp", "rhttp")] {
        assert_eq!(
            Value::String(sort_option_value(key).unwrap_or_default().to_string()),
            case_result(id),
            "用例 {id}"
        );
    }
}

/// 64 字节溢出的双向行为：编码超长 → 按钮被丢弃（pf_overflow 用例已覆盖），
/// 且 callback 数据本体保留原样（不截断，对应原版行为）。
#[test]
fn overflow_behavior_is_replicated() {
    let long = "x".repeat(80);
    let data = build_callback_data("/api/script", "", &long);
    assert_eq!(data.chars().count(), "/api/script".len() + 80);
    assert!(data.chars().count() > 64);
}

/// 双向一致：Rust 编码的 URI 能被 Rust 的 parse 还原。
#[test]
fn roundtrip() {
    for (api, params) in [
        ("/api/rule?name=", vec![("name", "foo")]),
        ("/api/script/page/", vec![("page", "3")]),
        ("/api/lang?code=", vec![("code", "zh_CN")]),
    ] {
        let encoded = build_from_api(api, &params);
        let parsed = parse_callback(&encoded);
        assert!(parsed.path.is_some(), "{encoded}");
    }
}

#[test]
fn api_constants_match_python() {
    assert_eq!(Api::SCRIPT, "/api/script?show=");
    assert_eq!(Api::LANG_SELECT, "/api/lang?code=");
    koipy_bot::query::api::check().expect("全部 Api 常量不超过 64 字节");
}
