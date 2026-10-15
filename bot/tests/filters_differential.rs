//! TG-02 权限判定差分测试：Rust 的 `filters::actor` 函数族 vs Python oracle 基线。
//!
//! 基线由 `tests/oracle/filters_actor_oracle.py` 在 `$KOIPY_PY` 下用它的
//! venv 生成（合成名单，不含真实配置），输出到 `tests/fixtures/filters_actor_baseline.json`。
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use koipy_bot::filters::{is_actor_in, is_admin_actor, is_member_actor, is_user_actor, split_actor_config};
use serde_json::Value as Json;
use serde_yaml::Value as Yaml;

fn baseline() -> Json {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("filters_actor_baseline.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取基线失败 {}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("基线 JSON 解析失败: {e}"))
}

/// Python 侧配置项 → serde_yaml::Value（JSON 数组元素逐个转换）。
fn to_yaml(v: &Json) -> Yaml {
    match v {
        Json::Null => Yaml::Null,
        Json::Bool(b) => Yaml::Bool(*b),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Yaml::Number(i.into())
            } else {
                Yaml::Number(n.as_f64().unwrap_or_default().into())
            }
        }
        Json::String(s) => Yaml::String(s.clone()),
        other => panic!("基线里不该出现复合类型: {other}"),
    }
}

fn yaml_list(values: &[Json]) -> Vec<Yaml> {
    values.iter().map(to_yaml).collect()
}

/// Python 的 `sorted({ids})` 里 bool 会以 true/false 出现；归一到整数再比较。
fn normalize_id(v: &Json) -> Json {
    match v {
        Json::Bool(true) => Json::Number(1.into()),
        Json::Bool(false) => Json::Number(0.into()),
        other => other.clone(),
    }
}

fn ids_json(set: &std::collections::HashSet<i64>) -> Vec<Json> {
    let mut out: Vec<Json> = set.iter().map(|i| Json::Number((*i).into())).collect();
    out.sort_by_key(|v| v.as_i64().unwrap_or_default());
    out
}

fn names_json(set: &std::collections::HashSet<String>) -> Vec<Json> {
    let mut out: Vec<String> = set.iter().cloned().collect();
    out.sort();
    out.into_iter().map(Json::String).collect()
}

fn split_json(split: &(std::collections::HashSet<i64>, std::collections::HashSet<String>)) -> Json {
    serde_json::json!({
        "ids": ids_json(&split.0),
        "names": names_json(&split.1),
    })
}

#[test]
fn differential_baseline_matches_python_actor_functions() {
    let data = baseline();

    let cases = data["cases"].as_array().unwrap_or_else(|| panic!("cases 缺失"));
    assert_eq!(cases.len(), 4, "用例数变化说明基线被重生成，需同步检查本测试");

    for case in cases {
        let admin = yaml_list(case["admin"].as_array().unwrap_or_else(|| panic!("admin 缺失")));
        let user = yaml_list(case["user"].as_array().unwrap_or_else(|| panic!("user 缺失")));

        assert_eq!(
            serde_json::to_value(split_json(&split_actor_config(&admin))).unwrap_or_else(|e| panic!("{e}")),
            normalize_case(&case["admin_split"]),
            "admin 列表 {:?} 的拆分不一致",
            case["admin"]
        );
        assert_eq!(
            serde_json::to_value(split_json(&split_actor_config(&user))).unwrap_or_else(|e| panic!("{e}")),
            normalize_case(&case["user_split"]),
            "user 列表 {:?} 的拆分不一致",
            case["user"]
        );

        for probe in case["probes"].as_array().unwrap_or_else(|| panic!("probes 缺失")) {
            let username = probe["username"].as_str();
            let is_admin = if probe["actor_id"].is_null() {
                is_actor_in(&admin, None, username)
            } else {
                is_admin_actor(&admin, probe["actor_id"].as_i64().unwrap_or_default(), username)
            };
            let is_user = if probe["actor_id"].is_null() {
                is_actor_in(&user, None, username)
            } else {
                is_user_actor(&user, probe["actor_id"].as_i64().unwrap_or_default(), username)
            };
            let is_member = if probe["actor_id"].is_null() {
                is_actor_in(&admin, None, username) || is_actor_in(&user, None, username)
            } else {
                is_member_actor(&admin, &user, probe["actor_id"].as_i64().unwrap_or_default(), username)
            };

            assert_eq!(is_admin, probe["is_admin"], "probe {probe} is_admin 不一致");
            assert_eq!(is_user, probe["is_user"], "probe {probe} is_user 不一致");
            assert_eq!(is_member, probe["is_member"], "probe {probe} is_member 不一致");
        }
    }

    for entry in data["is_actor_in"]
        .as_array()
        .unwrap_or_else(|| panic!("is_actor_in 缺失"))
    {
        let values = yaml_list(entry["values"].as_array().unwrap_or_else(|| panic!("values 缺失")));
        let actor_id = entry["actor_id"].as_i64();
        let username = entry["username"].as_str();
        assert_eq!(
            is_actor_in(&values, actor_id, username),
            entry["is_actor_in"],
            "is_actor_in {entry} 不一致"
        );
    }
}

/// 把基线里的 bool 归一成整数（Python True 在集合里 == 1）。
fn normalize_case(v: &Json) -> Json {
    let mut out = v.clone();
    if let Some(ids) = out.get_mut("ids").and_then(|i| i.as_array_mut()) {
        for id in ids.iter_mut() {
            *id = normalize_id(id);
        }
    }
    out
}

/// 守卫：基线必须覆盖 Python 侧的边界怪癖，防止 fixture 退化成平凡用例。
#[test]
fn baseline_covers_the_python_quirks() {
    let data = baseline();
    let cases = data["cases"].as_array().unwrap_or_else(|| panic!("cases 缺失"));

    // 用例 4：bool → 整数（Python isinstance(True, int)）、float/None 被跳过
    let bool_case = &cases[3];
    assert_eq!(
        normalize_case(&bool_case["admin_split"])["ids"],
        serde_json::json!([1]),
        "true 应归一为 id 1"
    );
    assert_eq!(
        bool_case["probes"][0]["is_admin"],
        serde_json::json!(true),
        "actor_id=1 应命中 admin=[true, 1.5, null]"
    );
    assert_eq!(
        bool_case["probes"][0]["is_user"],
        serde_json::json!(false),
        "float/None 项应被丢弃，user=[false] 不该被 username=true 命中"
    );

    // 用例 2：数字字符串（含前导零）按 int 解析；int 名单不匹配字符串形态的 actor
    let digit_case = &cases[1];
    assert_eq!(
        normalize_case(&digit_case["admin_split"])["ids"],
        serde_json::json!([678, 12345])
    );
    assert_eq!(
        digit_case["probes"][3]["is_admin"],
        serde_json::json!(false),
        "username=\"12345\" 不该命中 int 名单"
    );
}
