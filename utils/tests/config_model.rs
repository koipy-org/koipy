//! Checks configuration types, defaults, and field behavior.
#![allow(clippy::panic)]

use koipy_core::config::model::{
    KoiConfig, LOG_DISABLE, LOG_INFO, LOG_WARNING, MiaoSpeedSlave, ParsedSlave, Pixel, RuntimeCfg, SORT_MAX_SPEED_R,
    SORT_ORIGIN, SORT_RTT_R, SPEED_FORMAT_BIT_BINARY, SPEED_FORMAT_BYTE_DECIMAL, admin_ids, is_valid_log_level,
    log_level_no, sort_alias, speed_format_from_str,
};
use serde_yaml::Value;

const EXAMPLE: &str = include_str!("../../resources/config.example.yaml");

fn load_example() -> KoiConfig {
    KoiConfig::from_yaml_str(EXAMPLE).unwrap_or_else(|e| panic!("example 配置必须可加载: {e}"))
}

fn load(text: &str) -> KoiConfig {
    KoiConfig::from_yaml_str(text).unwrap_or_else(|e| panic!("必须可加载: {e}"))
}

#[test]
fn loads_the_real_example_config() {
    let cfg = load_example();
    assert_eq!(cfg.bot.cacheTime, 60);
    assert!((cfg.bot.echoLimit - 0.8).abs() < f64::EPSILON);
    assert_eq!(cfg.runtime.speedNodes, Some(300));
    assert_eq!(cfg.runtime.duration, Some(10));
    assert_eq!(cfg.image.title, "节点测试机器人");
    assert_eq!(cfg.image.speedFormat, SPEED_FORMAT_BYTE_DECIMAL);
    assert_eq!(cfg.log_level, LOG_INFO);
    assert_eq!(cfg.translation.lang, "zh-CN");
    assert!(!cfg.rules.is_empty(), "example 配置里应有 rules");
    assert!(!cfg.scripts().is_empty());
}

#[test]
fn report_offsets_default_to_zero_and_round_trip_independently() {
    let image = load("{}").image;
    assert_eq!((image.fontOffsetY, image.emojiOffsetY), (0, 0));
    let cfg = load("image:\n  fontOffsetY: 5\n  emojiOffsetY: -4\n");
    let image = load(&cfg.to_yaml_string().unwrap_or_else(|e| panic!("{e}"))).image;
    assert_eq!((image.fontOffsetY, image.emojiOffsetY), (5, -4));
}

#[test]
fn translation_resource_keys_are_normalized() {
    let cfg = load_example();
    let keys: Vec<&String> = cfg.translation.resources.keys().collect();
    assert!(
        cfg.translation.resources.contains_key("zh_CN"),
        "原文件是 zh-CN，规范化后应为 zh_CN，实际: {keys:?}"
    );
    assert!(cfg.translation.resources.contains_key("en_us"));
}

#[test]
fn scripts_are_sorted_by_rank() {
    let cfg = load_example();
    let ranks: Vec<i64> = cfg.scripts().iter().map(|s| s.rank).collect();
    let mut sorted = ranks.clone();
    sorted.sort();
    assert_eq!(ranks, sorted, "scripts 必须按 rank 升序");
    assert_eq!(ranks.first(), Some(&-100), "TEST_PING_RTT 的 rank 是 -100");
}

#[test]
fn slaves_dispatch_by_type() {
    let cfg = load_example();
    let parsed = cfg.slaveConfig.parsed_slaves();
    assert_eq!(parsed.len(), 1);
    match &parsed[0] {
        ParsedSlave::MiaoSpeed(s) => {
            assert_eq!(s.id.as_deref(), Some("localmiaospeed"));
            assert_eq!(s.address.as_deref(), Some("127.0.0.1:8765"));
            assert!(s.ready());
            assert!(!s.is_unsafe(), "127.0.0.1 应判定为安全");
        }
        other => panic!("期望 miaospeed，实际 {other:?}"),
    }
}

#[test]
fn unknown_slave_type_is_skipped() {
    let cfg = load(
        "slaveConfig:\n  slaves:\n    - id: a\n      type: not-a-real-type\n    - id: b\n      type: miaospeed\n      address: x\n      token: y\n",
    );
    assert_eq!(cfg.slaveConfig.parsed_slaves().len(), 1);
}

#[test]
fn empty_document_keeps_defaults_and_does_not_error() {
    let cfg = load("null");
    assert_eq!(cfg.log_level, LOG_INFO);
    assert_eq!(cfg.bot.cacheTime, 60);
}

#[test]
fn non_mapping_root_is_rejected_with_python_style_message() {
    let Err(err) = KoiConfig::from_yaml_str("- a\n- b\n") else {
        panic!("列表根节点必须报错");
    };
    let text = err.to_string();
    assert!(text.contains("配置根节点必须是键值映射"), "实际: {text}");
    assert!(text.contains("list"), "应含 Python 类型名 list，实际: {text}");
}

#[test]
fn webapp_alias_maps_to_webapi() {
    let cfg = load("webapp:\n  enable: true\n  address: 0.0.0.0:1\n");
    assert!(cfg.webapi.enable);
    assert_eq!(cfg.webapi.address, "0.0.0.0:1");
}

#[test]
fn webapi_legacy_keys_are_migrated() {
    let cfg = load("webapi:\n  host: 0.0.0.0\n  port: 9000\n  authToken: secret\n  https: true\n");
    assert_eq!(cfg.webapi.address, "0.0.0.0:9000");
    assert_eq!(cfg.webapi.password, "secret");
    assert!(cfg.webapi.tls);
}

#[test]
fn webapi_legacy_port_falls_back_when_invalid() {
    let cfg = load("webapi:\n  host: 1.2.3.4\n  port: 0\n");
    assert_eq!(cfg.webapi.address, "1.2.3.4:8899");
}

#[test]
fn rule_runtime_starts_from_null_and_keeps_specified_fields() {
    let cfg = load("rules:\n  - name: r1\n    runtime:\n      duration: 30\n");
    let rt = cfg.rules[0]
        .runtime
        .as_ref()
        .unwrap_or_else(|| panic!("runtime 应存在"));
    let parsed: RuntimeCfg = serde_yaml::from_value(rt.clone()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(parsed.duration, Some(30));
    assert_eq!(
        parsed.speedNodes, None,
        "未指定的字段必须是 None（局部覆盖语义），而不是全局默认值"
    );
}

#[test]
fn missing_rule_runtime_stays_none() {
    let cfg = load("rules:\n  - name: r1\n");
    assert!(cfg.rules[0].runtime.is_none());
}

#[test]
fn rule_slaveid_is_deduplicated_and_filtered() {
    let cfg = load("rules:\n  - name: r1\n    slaveid: [a, b, a]\n");
    let mut ids = cfg.rules[0].slaveid.clone();
    ids.sort();
    assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn runtime_speed_files_keep_only_http_entries() {
    let cfg = load("runtime:\n  speedFiles:\n    - https://a/b\n    - ftp://c/d\n    - not-a-url\n");
    assert_eq!(cfg.runtime.speedFiles, Some(vec!["https://a/b".to_string()]));
}

#[test]
fn admin_ids_accept_only_str_and_int() {
    let values: Vec<Value> = serde_yaml::from_str("[123, abc, true, [1], {a: 1}]").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(admin_ids(&values), vec!["123".to_string(), "abc".to_string()]);
}

#[test]
fn yaml_round_trip_is_idempotent() {
    let cfg = load_example();
    let once = cfg.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    let again = load(&once);
    let twice = again.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(once, twice, "导出→导入→导出必须稳定");
}

#[test]
fn exported_yaml_uses_dashed_keys() {
    let cfg = load_example();
    let text = cfg.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    assert!(text.contains("log-level"), "顶层 log_level 应导出为 log-level");
}

#[test]
fn json_export_is_compact_and_ascii_escaped() {
    // 用最小配置：example 里的 JS 脚本内容自带 ": "，会干扰分隔符断言。
    let cfg = load("image:\n  title: 节点\nbot:\n  cacheTime: 60\n");
    let text = cfg.to_json_string().unwrap_or_else(|e| panic!("{e}"));
    assert!(!text.contains(": "), "必须是紧凑分隔符，实际: {text}");
    assert!(!text.contains(", "), "必须是紧凑分隔符，实际: {text}");
    assert!(
        !text.contains('节'),
        "非 ASCII 必须被转义（ensure_ascii=True），实际: {text}"
    );
    assert!(text.contains("\\u8282"), "节 应转义为 \\u8282，实际: {text}");
    assert!(text.contains("\\u70b9"), "点 应转义为 \\u70b9，实际: {text}");
    assert!(text.contains("\"cacheTime\":60"), "实际: {text}");
}

#[test]
fn pixel_threshold_parsing() {
    let p = Pixel::from_threshold("1200x800");
    assert_eq!((p.width, p.height), (1200, 800));
    let bad = Pixel::from_threshold("abc");
    assert_eq!((bad.width, bad.height), (2500, 3500));
    let partial = Pixel::from_threshold("0x500");
    assert_eq!(partial.width, 2500, "非正宽度应保留默认");
    assert_eq!(partial.height, 500);
}

#[test]
fn sort_aliases_map_to_chinese_constants() {
    assert_eq!(sort_alias("o"), Some(SORT_ORIGIN));
    assert_eq!(sort_alias("rrtt"), Some(SORT_RTT_R));
    assert_eq!(sort_alias("mrspeed"), Some(SORT_MAX_SPEED_R));
    assert_eq!(sort_alias("nope"), None);
}

#[test]
fn log_level_helpers() {
    assert!(is_valid_log_level(LOG_WARNING));
    assert!(!is_valid_log_level("TRACE"));
    assert_eq!(log_level_no(LOG_INFO), Some(20.0));
    assert_eq!(log_level_no(LOG_DISABLE), Some(f64::INFINITY));
    assert_eq!(log_level_no("TRACE"), None);
}

#[test]
fn speed_format_falls_back_to_byte_decimal() {
    assert_eq!(speed_format_from_str("bit/binary"), SPEED_FORMAT_BIT_BINARY);
    assert_eq!(speed_format_from_str("bogus"), SPEED_FORMAT_BYTE_DECIMAL);
}

#[test]
fn miaospeed_reverse_semantics() {
    let mut slave = MiaoSpeedSlave {
        reverse: true,
        id: Some("r1".to_string()),
        token: Some("t".to_string()),
        ..MiaoSpeedSlave::default()
    };
    assert!(slave.is_reverse());
    assert!(slave.ready(), "反向模式不需要 address");
    assert!(slave.is_unsafe(), "未开 reverseTLS 应判定为不安全");
    slave.reverseTLS = true;
    assert!(!slave.is_unsafe());
}

#[test]
fn defaults_match_python_when_config_is_empty() {
    let cfg = KoiConfig::default();
    assert_eq!(cfg.bot.cacheTime, 60);
    assert!((cfg.bot.echoLimit - 0.8).abs() < f64::EPSILON);
    assert_eq!(cfg.runtime.speedNodes, Some(300));
    assert_eq!(
        cfg.runtime.pingURL.as_deref(),
        Some("https://www.gstatic.com/generate_204")
    );
    assert_eq!(cfg.slaveConfig.speedScheduling, "pipeline");
    assert_eq!(cfg.subconverter.mode, "builtin");
    assert!(cfg.subconverter.islocal());
    assert_eq!(cfg.subscription.age.publicKeyHeader, "X-Age-Public-Key");
    assert_eq!(cfg.webapi.address, "127.0.0.1:8899");
    assert_eq!(cfg.webapi.allowOrigins.len(), 4);
    assert_eq!(cfg.image.pixelThreshold, "2500x3500");
    assert_eq!(cfg.image.watermark.angle, -16.0);
}

#[test]
fn reverse_backends_without_ids_use_distinct_comment_keys() {
    let cfg = load(
        r#"
slaveConfig:
  slaves:
    - {type: miaospeed, reverse: true, comment: east, token: first}
    - {type: miaospeed, reverse: true, comment: west, token: second}
    - {type: miaospeed, reverse: true, id: " ", comment: west, token: rotated}
"#,
    );
    let slaves = koipy_core::miaospeed::reverse_pool::miaospeed_slaves_from_config(&cfg);
    assert_eq!(slaves.len(), 2);
    assert_eq!(slaves[0].id.as_deref(), Some("east"));
    assert_eq!(slaves[0].token.as_deref(), Some("first"));
    assert_eq!(slaves[1].id.as_deref(), Some("west"));
    assert_eq!(slaves[1].token.as_deref(), Some("rotated"));
}
