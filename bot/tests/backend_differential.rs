//! MS-03/MS-04 后端编排层与 Python 基线的差分断言。
//!
//! 基线由 `tests/oracle/backend_oracle.py` 在原仓库（`$KOIPY_PY`）的
//! venv 里生成到 `tests/fixtures/backend_baseline.json`。重新生成命令见
//! 该脚本头注释。

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use serde_json::{Value, json};

use koipy_bot::backend::geo::{cleaning_geo, get_stack, ip_mask, normalize_proxy_type};
use koipy_bot::backend::merge::{BackendResultMerger, merge_geo_results};
use koipy_bot::miaospeed::progress::{format_single_progress, progress_bar, realtime_limit};
use koipy_bot::miaospeed::request::{build_request_matrix, normalize_slave, resolve_runtime_options};
use koipy_bot::miaospeed::results::ResultAccumulator;
use koipy_bot::miaospeed::task_types::{SlaveRuntimeOption, TaskResult};
use koipy_bot::state::builtin_language;
use koipy_core::config::model::{MiaoSpeedSlave, RuntimeCfg};
use koipy_core::miaospeed::{SlaveRequest as ProtocolRequest, SlaveResponse};
use koipy_core::types::items::ItemType;

fn baseline() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/backend_baseline.json"
    ))
    .expect("backend_baseline.json 存在（先跑 tests/oracle/backend_oracle.py）");
    serde_json::from_str(&text).expect("fixture 是合法 JSON")
}

fn case(baseline: &Value, name: &str) -> Value {
    baseline
        .get("cases")
        .and_then(Value::as_array)
        .expect("cases 数组")
        .iter()
        .find(|c| c.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|c| c.get("value").cloned())
        .unwrap_or_else(|| panic!("case {name} 不在基线里"))
}

fn assert_case(baseline: &Value, name: &str, actual: Value) {
    let expected = case(baseline, name);
    assert_eq!(
        actual, expected,
        "case {name} 差分失败\n  期望: {expected}\n  实际: {actual}"
    );
}

fn lang_pack() -> Arc<koipy_core::localization::LanguagePack> {
    Arc::new(builtin_language())
}

// ---------------------------------------------------------------------------
// 矩阵构造
// ---------------------------------------------------------------------------

#[test]
fn matrix_cases() {
    let base = baseline();
    let user_script = koipy_core::config::model::Script {
        r#type: "gojajs".to_string(),
        name: "usertest".to_string(),
        rank: 5,
        content: "console.log(1)".to_string(),
    };
    let variants: Vec<(&str, Vec<ItemType>)> = vec![
        (
            "ping_only",
            vec![
                ItemType::from_name("TEST_PING_RTT"),
                ItemType::from_name("TEST_PING_RTT"),
            ],
        ),
        (
            "speed_mix",
            vec![
                ItemType::from_name("TEST_PING_RTT"),
                ItemType::from_name("SPEED_AVERAGE"),
                ItemType::from_name("UDP_TYPE"),
            ],
        ),
        ("script_item", vec![ItemType::from_script(&user_script)]),
        ("empty", vec![]),
    ];
    for (name, items) in variants {
        let entries = build_request_matrix(Some(&items));
        let actual = Value::Array(
            entries
                .iter()
                .map(|e| json!({"Type": e.Type.as_str(), "Params": e.Params}))
                .collect(),
        );
        assert_case(&base, &format!("matrix_{name}"), actual);
    }
}

// ---------------------------------------------------------------------------
// runtime 归一化
// ---------------------------------------------------------------------------

#[test]
fn resolve_runtime_defaults_case() {
    let base = baseline();
    let runtime = SlaveRuntimeOption::default();
    // 与 oracle 侧显式构造的 defaults 一致（不依赖仓库 config.yaml）。
    let defaults = RuntimeCfg {
        ipstack: Some(true),
        entrance: Some(true),
        protectContent: Some(false),
        enableDNSInject: Some(false),
        speedFiles: Some(vec![
            "https://dl.google.com/dl/android/studio/install/3.4.1.0/android-studio-ide-183.5522156-windows.exe"
                .to_string(),
            "https://officecdn.microsoft.com/sg/492350f6-3a01-4f97-b9c0-c7c6ddf67d60/media/zh-CN/O365ProPlusRetail.img"
                .to_string(),
        ]),
        ..RuntimeCfg::default()
    };
    let resolved = resolve_runtime_options(&runtime, Some(&defaults));
    let actual = json!({
        "ipstack": resolved.ipstack,
        "entrance": resolved.entrance,
        "output": resolved.output,
        "speedFiles": resolved.speedFiles,
        "protectContent": resolved.protectContent,
        "enableDNSInject": resolved.enableDNSInject,
    });
    assert_case(&base, "resolve_runtime_defaults", actual);
}

#[test]
fn normalize_slave_case() {
    let base = baseline();
    let slave = MiaoSpeedSlave {
        path: None,
        ..Default::default()
    };
    let normalized = normalize_slave(&slave);
    assert_case(
        &base,
        "normalize_slave_path",
        json!({"path": normalized.path, "input_path": slave.path}),
    );
}

// ---------------------------------------------------------------------------
// 进度呈现
// ---------------------------------------------------------------------------

#[test]
fn progress_bar_cases() {
    let base = baseline();
    let lang = lang_pack();
    let (bar, pct) = progress_bar(6, 10, lang.as_ref());
    assert_case(
        &base,
        "progress_bar_half",
        json!({"bar": bar, "pct": (pct * 10000.0).round() / 10000.0}),
    );
    let (bar, pct) = progress_bar(0, 0, lang.as_ref());
    assert_case(
        &base,
        "progress_bar_zero_total",
        json!({"bar": bar, "pct": (pct * 10000.0).round() / 10000.0}),
    );
}

#[test]
fn format_single_progress_cases() {
    let base = baseline();
    let lang = lang_pack();
    let speed = format_single_progress(1, 7, 10, 2, "Local", lang.as_ref());
    assert_case(&base, "format_single_progress_speed", json!(speed));
    let geo = format_single_progress(2, 3, 10, 0, "US", lang.as_ref());
    assert_case(&base, "format_single_progress_geo", json!(geo));
}

#[test]
fn realtime_limit_case() {
    let base = baseline();
    assert_case(
        &base,
        "realtime_limit",
        json!([
            realtime_limit(1, 40),
            realtime_limit(2, 40),
            realtime_limit(4, 40),
            realtime_limit(80, 40),
        ]),
    );
}

#[test]
fn task_core_label_cases() {
    let base = baseline();
    let req = koipy_bot::miaospeed::task_types::TaskRequest {
        items: vec![ItemType::from_name("SPEED_AVERAGE")],
        ..Default::default()
    };
    assert_case(
        &base,
        "task_core_label_speed",
        json!(koipy_bot::miaospeed::progress::task_core_label(&req)),
    );
    let mut req2 = koipy_bot::miaospeed::task_types::TaskRequest {
        items: vec![ItemType::script_item()],
        ..Default::default()
    };
    req2.items[0].name = "GEOIP_INBOUND".to_string();
    assert_case(
        &base,
        "task_core_label_geo",
        json!(koipy_bot::miaospeed::progress::task_core_label(&req2)),
    );
}

// ---------------------------------------------------------------------------
// 纯函数语料
// ---------------------------------------------------------------------------

#[test]
fn normalize_proxy_type_case() {
    let base = baseline();
    let types = [
        "ss",
        "SS",
        "ssr",
        "shadowsocksr",
        "tuic",
        "vless",
        "http",
        "https",
        "socks5",
        "anytls",
        "vmess",
        "trojan",
        "",
        "N/A",
    ];
    // None 与 "N/A" 不同：Python None → str(None or "") → ""；此处直接对齐语料。
    let corpus: Vec<Value> = types
        .iter()
        .map(|t| normalize_proxy_type(&Value::String(t.to_string())))
        .map(Value::String)
        .collect();
    let expected: Vec<Value> = case(&base, "normalize_proxy_type").as_array().expect("数组").clone();
    // Python 语料最后一个是 None → ""；Rust 用空串等价替换。
    let actual: Vec<Value> = types
        .iter()
        .map(|t| {
            if *t == "N/A" {
                normalize_proxy_type(&Value::Null)
            } else {
                normalize_proxy_type(&Value::String(t.to_string()))
            }
        })
        .map(Value::String)
        .collect();
    assert_eq!(expected.len(), actual.len());
    for (i, (e, a)) in expected.iter().zip(actual.iter()).enumerate() {
        assert_eq!(e, a, "normalize_proxy_type[{i}] 差分失败");
    }
    let _ = corpus;
}

#[test]
fn ip_mask_case() {
    let base = baseline();
    let ips = ["1.2.3.4", "2001:db8::1", "a.b.c", ""];
    let mut actual = serde_json::Map::new();
    for ip in ips {
        for level in [1usize, 2] {
            for rev in [false, true] {
                // 键名对齐 Python str(bool)：True / False。
                let rev_key = if rev { "True" } else { "False" };
                actual.insert(
                    format!("{ip}|{level}|{rev_key}"),
                    Value::String(ip_mask(ip, level, rev)),
                );
            }
        }
    }
    assert_case(&base, "ip_mask", Value::Object(actual));
}

#[test]
fn get_stack_case() {
    let base = baseline();
    let stacks = [
        json!({"IPv4Stack": true, "IPv6Stack": true}),
        json!({"IPv4Stack": true, "IPv6Stack": []}),
        json!({"IPv4Stack": [], "IPv6Stack": [1]}),
        json!({"IPv4Stack": [], "IPv6Stack": []}),
    ];
    let actual: Vec<Value> = stacks
        .iter()
        .map(|s| Value::String(get_stack(s.as_object().expect("对象"))))
        .collect();
    assert_case(&base, "get_stack", Value::Array(actual));
}

// ---------------------------------------------------------------------------
// cleaning_geo / accumulator / merger
// ---------------------------------------------------------------------------

const GEO_PAYLOAD_IN: &str = r#"{
    "MainStack": {"country_code": "USCommercial", "asn": 15169, "organization": "Google LLC",
                  "asn_organization": "GOOGLE", "isp": "", "ip": "8.8.8.8"},
    "IPv4Stack": ["8.8.8.8"], "IPv6Stack": []
}"#;
const GEO_PAYLOAD_OUT: &str = r#"{
    "MainStack": {"country_code": "JP", "asn": 2497, "organization": "IIJ",
                  "asn_organization": "IIJ", "isp": "IIJ", "ip": "203.0.113.9"},
    "IPv4Stack": ["203.0.113.9"], "IPv6Stack": []
}"#;

fn geo_slot(matrices: Value, name: &str) -> Value {
    json!({
        "Grouping": "",
        "ProxyInfo": {"Name": name, "Address": "1.1.1.1", "Type": "ss"},
        "InvokeDuration": 3,
        "Matrices": matrices,
    })
}

fn geo_matrices() -> Value {
    json!([
        {"Type": "GEOIP_INBOUND", "Payload": GEO_PAYLOAD_IN},
        {"Type": "GEOIP_OUTBOUND", "Payload": GEO_PAYLOAD_OUT},
    ])
}

fn geo_fixtures() -> (Vec<Value>, SlaveRuntimeOption, serde_json::Map<String, Value>) {
    let runtime = SlaveRuntimeOption {
        ipstack: Some(true),
        entrance: Some(true),
        ..Default::default()
    };
    let res = vec![geo_slot(geo_matrices(), "node-1"), geo_slot(geo_matrices(), "node-2")];
    let cleaned = cleaning_geo(
        &res,
        &runtime,
        &koipy_bot::miaospeed::results::ResultKeys::from_pack(&builtin_language()),
    );
    (res, runtime, cleaned)
}

#[test]
fn cleaning_geo_case() {
    let base = baseline();
    let (_, _, cleaned) = geo_fixtures();
    assert_case(&base, "cleaning_geo", Value::Object(cleaned));
}

/// KI-002 回归：`CN<后缀>` 入口曾把「地区」追加两次，使该列比其他列长 1，
/// 随后按下标重建入口表时整列错位一格（表现为某个 SG 入口显示成 CN）。
/// 注意：差分基线只用 `USCommercial` / `JP`，覆盖不到这条路径，所以单独断言。
#[test]
fn cleaning_geo_cn_entrance_keeps_region_aligned() {
    let k = koipy_bot::miaospeed::results::ResultKeys::from_pack(&builtin_language());
    let runtime = SlaveRuntimeOption {
        ipstack: Some(true),
        entrance: Some(true),
        ..Default::default()
    };

    let slot = |name: &str, cc: &str, ip: &str, out_ip: &str| {
        let inbound = json!({
            "MainStack": {"country_code": cc, "asn": 1, "organization": "IN",
                          "asn_organization": "IN", "isp": "", "ip": ip},
            "IPv4Stack": [ip], "IPv6Stack": []
        })
        .to_string();
        let outbound = json!({
            "MainStack": {"country_code": "JP", "asn": 2, "organization": "OUT",
                          "asn_organization": "OUT", "isp": "", "ip": out_ip},
            "IPv4Stack": [out_ip], "IPv6Stack": []
        })
        .to_string();
        json!({
            "Grouping": "",
            "ProxyInfo": {"Name": name, "Address": "1.1.1.1", "Type": "ss"},
            "InvokeDuration": 3,
            "Matrices": [
                {"Type": "GEOIP_INBOUND", "Payload": inbound},
                {"Type": "GEOIP_OUTBOUND", "Payload": outbound},
            ],
        })
    };

    let res = vec![
        slot("node-1", "SG", "10.0.0.3", "203.0.113.1"),
        slot("node-2", "CNBeijing", "10.0.0.2", "203.0.113.2"),
        slot("node-3", "US", "10.0.0.1", "203.0.113.3"),
    ];

    let cleaned = cleaning_geo(&res, &runtime, &k);
    let inbound = cleaned
        .get("inbound")
        .and_then(Value::as_object)
        .expect("inbound 表存在");

    let regions: Vec<&str> = inbound[&k.region]
        .as_array()
        .expect("地区列是数组")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(regions, vec!["SG", "CN", "US"], "CN 入口不得让地区列错位");

    // 所有列长度必须一致，否则下游按 Index 重建入口表时会整体串行。
    let expected_len = regions.len();
    for (name, column) in inbound {
        if let Some(values) = column.as_array() {
            assert_eq!(values.len(), expected_len, "列 {name} 长度与地区列不一致");
        }
    }

    // 详细地区不受影响：CN 入口仍然保留后缀。
    let details: Vec<&str> = inbound[&k.detail_region]
        .as_array()
        .expect("详细地区列是数组")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(details, vec!["-", "Beijing", "-"]);
}

/// 回归：任务未显式指定 runtime 时，归一化后仍须保留「入口ip段」列。
#[test]
fn default_runtime_keeps_inbound_ip_range_column() {
    let k = koipy_bot::miaospeed::results::ResultKeys::from_pack(&builtin_language());
    let runtime = resolve_runtime_options(&SlaveRuntimeOption::default(), None);
    let res = vec![geo_slot(geo_matrices(), "node-1")];
    let cleaned = cleaning_geo(&res, &runtime, &k);
    let inbound = cleaned
        .get("inbound")
        .and_then(Value::as_object)
        .expect("inbound 表存在");
    let column = inbound
        .get(&k.inbound_ip_range)
        .and_then(Value::as_array)
        .expect("入口ip段列存在");
    assert_eq!(column.len(), 1);
    assert_eq!(column[0], json!("8.8.*.*"));
}

#[test]
fn accumulator_cases() {
    let base = baseline();
    let request = ProtocolRequest::default();
    let result_frame = json!({
        "Result": {
            "Results": [
                {
                    "Grouping": "",
                    "ProxyInfo": {"Name": "n2", "Address": "x", "Type": "vmess"},
                    "InvokeDuration": 1,
                    "Matrices": [
                        {"Type": "TEST_PING_CONN", "Payload": "{\"Value\": 233}"},
                        {"Type": "SPEED_AVERAGE", "Payload": "{\"Value\": 12345.6}"},
                    ],
                },
                {
                    "Grouping": "",
                    "ProxyInfo": {"Name": "n1", "Address": "x", "Type": "ss"},
                    "InvokeDuration": 1,
                    "Matrices": [
                        {"Type": "TEST_PING_CONN", "Payload": "{\"Value\": 100}"},
                        {"Type": "UDP_TYPE", "Payload": "{\"Value\": \"IPv4\"}"},
                        {"Type": "TEST_HIJACK_DETECTION", "Payload": "{\"SpeedIP\": \"1.2.3.4\", \"RealIP\": \"1.2.3.4\"}"},
                    ],
                },
            ]
        },
        "MiaoSpeedVersion": "0.9.9",
    });
    let mut acc = ResultAccumulator::new(&request, &[json!({"name": "n1"}), json!({"name": "n2"})]);
    let response = SlaveResponse::from_obj(&result_frame);
    let converted = acc.convert_result(&response);
    assert_case(&base, "accumulator_result", Value::Object(converted));

    let progress_frame = json!({
        "Progress": {
            "Index": 1,
            "Queuing": 2,
            "Record": {
                "Grouping": "",
                "ProxyInfo": {"Name": "n1", "Address": "x", "Type": "ss"},
                "InvokeDuration": 1,
                "Matrices": [{"Type": "TEST_PING_CONN", "Payload": "{\"Value\": 42}"}],
            },
        },
        "MiaoSpeedVersion": "0.9.9",
    });
    let mut acc2 = ResultAccumulator::new(&request, &[json!({"name": "n1"})]);
    let response2 = SlaveResponse::from_obj(&progress_frame);
    acc2.convert_progress(&response2);
    assert_case(&base, "accumulator_progress", Value::Object(acc2.progress_data.clone()));
}

fn make_task_result(names: Value, types: Value, delay: Value, extra: Option<Value>) -> TaskResult {
    let mut data = serde_json::Map::new();
    data.insert("节点名称".to_string(), names);
    data.insert("类型".to_string(), types);
    data.insert("HTTP延迟".to_string(), delay);
    if let Some(Value::Object(extra)) = extra {
        for (k, v) in extra {
            data.insert(k.clone(), v.clone());
        }
    }
    TaskResult {
        data,
        error: None,
        timeUsed: 1.0,
        startTime: 1.0,
        endTime: 2.0,
    }
}

#[test]
fn merger_cases() {
    let base = baseline();
    let keys = koipy_bot::miaospeed::results::ResultKeys::from_pack(&builtin_language());
    let merger = BackendResultMerger { keys: keys.clone() };
    let a = make_task_result(
        json!(["n1", "n2"]),
        json!(["ss", "vmess"]),
        json!([100, 200]),
        Some(json!({"消耗流量": 10.5, "version": "1.0"})),
    );
    let b = make_task_result(
        json!(["n2", "n1"]),
        json!(["vmess", "ss"]),
        json!([300, 400]),
        Some(json!({"消耗流量": "31.5", "version": "2.0"})),
    );
    let reference = vec![
        json!({"name": "n1", "type": "ss"}),
        json!({"name": "n2", "type": "vmess"}),
    ];
    let merged = merger.merge(&[a, b], &["甲".to_string(), "乙".to_string()], Some(&reference));
    assert_case(&base, "merger_aligned", Value::Object(merged.data.clone()));
    assert_case(
        &base,
        "merger_timing",
        json!({
            "startTime": merged.startTime,
            "endTime": merged.endTime,
            "timeUsed": merged.timeUsed,
        }),
    );

    let mut err_a = TaskResult::error_result("backend A down");
    err_a.startTime = 5.0;
    err_a.endTime = 6.0;
    err_a.timeUsed = 1.0;
    let mut err_b = TaskResult::error_result("backend B slow");
    err_b.startTime = 5.5;
    err_b.endTime = 7.0;
    err_b.timeUsed = 1.5;
    let merged_err = merger.merge(&[err_a, err_b], &["甲".to_string(), "乙".to_string()], None);
    assert_case(&base, "merger_errors", Value::Object(merged_err.data.clone()));
}

#[test]
fn merge_geo_results_case() {
    let base = baseline();
    let (_, _, cleaned) = geo_fixtures();
    let keys = koipy_bot::miaospeed::results::ResultKeys::from_pack(&builtin_language());
    let g1 = TaskResult {
        data: cleaned.clone(),
        error: None,
        timeUsed: 1.0,
        startTime: 1.0,
        endTime: 2.0,
    };
    let g2 = TaskResult {
        data: cleaned.clone(),
        error: None,
        timeUsed: 1.5,
        startTime: 1.5,
        endTime: 3.0,
    };
    let merged = merge_geo_results(&[g1, g2], &["甲".to_string(), "乙".to_string()], 4, &keys);
    assert_case(&base, "merge_geo_results", Value::Object(merged.data));
}
