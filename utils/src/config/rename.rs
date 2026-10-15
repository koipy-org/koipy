//! 配置键名规范化与空值清理，逐行对齐 Python 的 `BaseCFG.rename_to_obj`
//! 与 `ConfigManager.remove_none_values`。
//!
//! 这两条规则决定了「配置文件读进来长什么样」和「写回去长什么样」，
//! 是配置子系统里最容易出错、也最需要逐字对齐的部分。

use serde_yaml::{Mapping, Value};

/// 对应 `BaseCFG.rename_to_obj(obj, reverse=False, keep_none=False)`。
///
/// - 非映射直接原样返回（**不递归、不拷贝**）。
/// - `v is None and not keep_none` → 整个键被丢弃。
/// - 非字符串键：保留键本身，但值仍然递归处理。
/// - 键里含有分隔符时替换：默认 `-` → `_`；`reverse=true` 时 `_` → `-`。
///
/// ⚠️ 原版递归调用时**不传** `keep_none`，因此嵌套层永远按 `keep_none=false`
/// 处理。这里必须保持一致。
pub fn rename_to_obj(value: &Value, reverse: bool, keep_none: bool) -> Value {
    let Value::Mapping(map) = value else {
        return value.clone();
    };

    let (from, to) = if reverse { ('_', '-') } else { ('-', '_') };
    let mut out = Mapping::with_capacity(map.len());

    for (k, v) in map {
        if v.is_null() && !keep_none {
            continue;
        }
        // 递归时不传 keep_none，与原版一致。
        let converted = rename_to_obj(v, reverse, false);
        match k {
            Value::String(key) => {
                let new_key = if key.contains(from) {
                    key.replace(from, &to.to_string())
                } else {
                    key.clone()
                };
                out.insert(Value::String(new_key), converted);
            }
            other => {
                out.insert(other.clone(), converted);
            }
        }
    }

    Value::Mapping(out)
}

/// 读取方向：YAML 的 `-` → 内部的 `_`，并丢弃值为 null 的键。
pub fn rename_to_internal(value: &Value) -> Value {
    rename_to_obj(value, false, false)
}

/// **深度**读取方向：在 [`rename_to_obj`] 的基础上**同时递归进序列**。
///
/// 为什么需要它：原版 `rename_to_obj` 遇到 list 会直接返回、不递归（见 OB-001），
/// 但 `DictCFG.from_obj` 的第一行是 `obj = self.rename_to_obj(obj)` ——
/// **每个 CFG 对象都会对自己那一层再规范化一次**。列表里的映射元素会由各自的
/// CFG 对象（如 `Rule`、`Command`、`Slave`）规范化。
///
/// 因此「配置里所有映射的键最终都会被规范化」是原版的**净效果**，
/// Rust 侧用一次性深度改名即可等价实现，无需复刻逐层调用的机制。
pub fn rename_to_internal_deep(value: &Value) -> Value {
    rename_deep(value, false, false)
}

/// **深度**写出方向：内部 `_` → YAML `-`，同样递归进序列。
pub fn rename_to_yaml_deep(value: &Value) -> Value {
    rename_deep(value, true, false)
}

fn rename_deep(value: &Value, reverse: bool, keep_none: bool) -> Value {
    let (from, to) = if reverse { ('_', '-') } else { ('-', '_') };
    match value {
        Value::Mapping(map) => {
            let mut out = Mapping::with_capacity(map.len());
            for (k, v) in map {
                if v.is_null() && !keep_none {
                    continue;
                }
                let converted = rename_deep(v, reverse, false);
                match k {
                    Value::String(key) => {
                        let new_key = if key.contains(from) {
                            key.replace(from, &to.to_string())
                        } else {
                            key.clone()
                        };
                        out.insert(Value::String(new_key), converted);
                    }
                    other => {
                        out.insert(other.clone(), converted);
                    }
                }
            }
            Value::Mapping(out)
        }
        Value::Sequence(seq) => Value::Sequence(seq.iter().map(|item| rename_deep(item, reverse, false)).collect()),
        other => other.clone(),
    }
}

/// 写出方向：内部的 `_` → YAML 的 `-`。
pub fn rename_to_yaml(value: &Value) -> Value {
    rename_to_obj(value, true, false)
}

/// 对应 `ConfigManager.remove_none_values`。
///
/// 与 `rename_to_obj` 的丢 null 不同，这里是**递归清理**，且有一条容易被忽略的规则：
/// **清理后变空的映射会整体变成 null（从而被父级移除），但空序列会保留为空序列。**
pub fn remove_none_values(value: &Value) -> Value {
    remove_none_inner(value).unwrap_or(Value::Null)
}

fn remove_none_inner(value: &Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::Mapping(map) => {
            let mut out = Mapping::new();
            for (k, v) in map {
                if let Some(cleaned) = remove_none_inner(v) {
                    out.insert(k.clone(), cleaned);
                }
            }
            // 空映射 → None（被父级移除）
            if out.is_empty() {
                None
            } else {
                Some(Value::Mapping(out))
            }
        }
        Value::Sequence(seq) => {
            let mut out = Vec::with_capacity(seq.len());
            for item in seq {
                if let Some(cleaned) = remove_none_inner(item) {
                    out.push(cleaned);
                }
            }
            // 空序列保留
            Some(Value::Sequence(out))
        }
        other => Some(other.clone()),
    }
}

/// 把任意 YAML 值转换成紧凑 JSON 文本，对应 `to_json` 里的
/// `json.dumps(..., ensure_ascii=True, separators=(',', ':'))`。
///
/// `serde_json` 默认输出 UTF-8 原文，而 Python 在 `ensure_ascii=True` 下会把
/// 所有非 ASCII 字符转义成 `\uXXXX`（含 UTF-16 代理对）。为了让导出的字节
/// 与原版一致，这里在序列化后再做一次转义。
pub fn to_compact_json(value: &Value) -> serde_json::Result<String> {
    let json = yaml_to_json(value);
    Ok(ensure_ascii_escape(&serde_json::to_string(&json)?))
}

/// 生成用于差分比对的规范化 JSON：**键排序** + ensure_ascii + 紧凑分隔符。
///
/// 与 `to_compact_json` 的唯一区别是键会被排序，便于和 Python oracle
/// (`json.dumps(..., sort_keys=True)`) 做逐字节比较。
pub fn to_canonical_json(value: &Value) -> serde_json::Result<String> {
    let json = yaml_to_json_sorted(value);
    Ok(ensure_ascii_escape(&serde_json::to_string(&json)?))
}

fn yaml_to_json_sorted(value: &Value) -> serde_json::Value {
    match value {
        Value::Mapping(map) => {
            let mut entries: Vec<(String, &Value)> = map
                .iter()
                .map(|(k, v)| {
                    let key = match k {
                        Value::String(s) => s.clone(),
                        other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
                    };
                    (key, v)
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut obj = serde_json::Map::new();
            for (k, v) in entries {
                obj.insert(k, yaml_to_json_sorted(v));
            }
            serde_json::Value::Object(obj)
        }
        Value::Sequence(seq) => serde_json::Value::Array(seq.iter().map(yaml_to_json_sorted).collect()),
        other => yaml_to_json(other),
    }
}

/// 把字符串里所有非 ASCII 字符转义成 `\uXXXX`，规则与 Python `json.dumps` 一致。
///
/// JSON 输出中非 ASCII 只会出现在字符串字面量里，因此可以逐字符安全处理
/// （反斜杠本身是 ASCII，不会被误伤）。
pub fn ensure_ascii_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let cp = ch as u32;
        if cp < 0x80 {
            out.push(ch);
        } else if cp <= 0xFFFF {
            out.push_str(&format!("\\u{cp:04x}"));
        } else {
            // 基本多文种平面之外：输出 UTF-16 代理对
            let v = cp - 0x1_0000;
            let high = 0xD800 + (v >> 10);
            let low = 0xDC00 + (v & 0x3FF);
            out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
        }
    }
    out
}

fn yaml_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::from(i)
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::from(u)
            } else {
                serde_json::Value::from(n.as_f64().unwrap_or_default())
            }
        }
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Sequence(seq) => serde_json::Value::Array(seq.iter().map(yaml_to_json).collect()),
        Value::Mapping(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                let key = match k {
                    Value::String(s) => s.clone(),
                    other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
                };
                obj.insert(key, yaml_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../resources/config.example.yaml");

    fn parse(text: &str) -> Value {
        serde_yaml::from_str(text).unwrap_or_else(|e| panic!("fixture 必须可解析: {e}"))
    }

    fn keys(value: &Value) -> Vec<String> {
        match value {
            Value::Mapping(map) => map
                .keys()
                .filter_map(|k| match k {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn dashes_become_underscores_on_load() {
        let v = parse("bot-token: abc\nlog-level: INFO\nplain: 1\n");
        let out = rename_to_internal(&v);
        assert_eq!(keys(&out), vec!["bot_token", "log_level", "plain"]);
    }

    #[test]
    fn underscores_become_dashes_on_save() {
        let v = parse("bot_token: abc\nlog_level: INFO\nplain: 1\n");
        let out = rename_to_yaml(&v);
        assert_eq!(keys(&out), vec!["bot-token", "log-level", "plain"]);
    }

    #[test]
    fn null_values_are_dropped() {
        let v = parse("a: 1\nb: null\nc: ~\n");
        let out = rename_to_internal(&v);
        assert_eq!(keys(&out), vec!["a"], "值为 null 的键必须被丢弃");
    }

    #[test]
    fn keep_none_preserves_null_values() {
        let v = parse("a: 1\nb: null\n");
        let out = rename_to_obj(&v, false, true);
        assert_eq!(keys(&out), vec!["a", "b"]);
    }

    #[test]
    fn keep_none_is_not_propagated_into_nested_mappings() {
        // 原版递归调用不传 keep_none，所以嵌套层的 null 仍然被丢弃。
        let v = parse("outer:\n  inner: null\n  kept: 1\n");
        let out = rename_to_obj(&v, false, true);
        let Value::Mapping(map) = &out else {
            panic!("应为映射");
        };
        let inner = map
            .get(Value::String("outer".into()))
            .unwrap_or_else(|| panic!("outer 必须存在"));
        assert_eq!(keys(inner), vec!["kept"], "嵌套层的 null 必须被丢弃");
    }

    #[test]
    fn nested_keys_are_renamed_recursively() {
        let v = parse("slave-config:\n  health-check:\n    num-samples: 10\n");
        let out = rename_to_internal(&v);
        assert_eq!(keys(&out), vec!["slave_config"]);
        let Value::Mapping(map) = &out else {
            panic!("应为映射")
        };
        let inner = map
            .get(Value::String("slave_config".into()))
            .unwrap_or_else(|| panic!("slave_config 必须存在"));
        assert_eq!(keys(inner), vec!["health_check"]);
    }

    #[test]
    fn non_mapping_is_returned_untouched() {
        let v = Value::String("x".into());
        assert_eq!(rename_to_internal(&v), v);
        let seq = parse("- a\n- b\n");
        assert_eq!(rename_to_internal(&seq), seq, "序列不递归、不拷贝");
    }

    #[test]
    fn sequence_items_inside_a_mapping_are_not_renamed() {
        // 原版只对 dict 递归；list 里的 dict 元素不会被处理（因为 list 不是 dict）。
        let v = parse("rules:\n  - rule-name: x\n");
        let out = rename_to_internal(&v);
        let Value::Mapping(map) = &out else {
            panic!("应为映射")
        };
        let Value::Sequence(seq) = map
            .get(Value::String("rules".into()))
            .unwrap_or_else(|| panic!("rules 必须存在"))
        else {
            panic!("rules 应为序列");
        };
        assert_eq!(keys(&seq[0]), vec!["rule-name"], "序列内元素保持原样");
    }

    #[test]
    fn remove_none_drops_empty_mappings_but_keeps_empty_sequences() {
        let v = parse("empty_map: {}\nempty_list: []\nkept: 1\n");
        let out = remove_none_values(&v);
        assert_eq!(keys(&out), vec!["empty_list", "kept"]);
    }

    #[test]
    fn remove_none_filters_null_items_from_sequences() {
        let v = parse("a:\n  - 1\n  - null\n  - 2\n");
        let out = remove_none_values(&v);
        let Value::Mapping(map) = &out else {
            panic!("应为映射")
        };
        let Value::Sequence(seq) = map
            .get(Value::String("a".into()))
            .unwrap_or_else(|| panic!("a 必须存在"))
        else {
            panic!("a 应为序列");
        };
        assert_eq!(seq.len(), 2, "null 元素必须被过滤");
    }

    #[test]
    fn remove_none_returns_null_for_null_input() {
        assert_eq!(remove_none_values(&Value::Null), Value::Null);
    }

    #[test]
    fn real_example_config_survives_a_round_trip() {
        // 差分检查：example 配置读入（- → _、丢 null）再写出（_ → -），
        // 顶层键集合必须与原始文件一致。
        let original = parse(EXAMPLE);
        let internal = rename_to_internal(&original);
        let back = rename_to_yaml(&internal);

        let mut before = keys(&original);
        let mut after = keys(&back);
        before.sort();
        after.sort();
        assert_eq!(before, after, "config.example.yaml 往返后顶层键集合发生了变化");
        assert!(
            before.contains(&"slaveConfig".to_string()),
            "顶层键应为 YAML 形态（camelCase 不含连字符）"
        );
    }

    #[test]
    fn real_example_config_has_expected_top_level_keys() {
        let internal = rename_to_internal(&parse(EXAMPLE));
        let got = keys(&internal);
        for expected in [
            "license",
            "admin",
            "network",
            "subscription",
            "webapi",
            "bot",
            "image",
            "runtime",
            "scriptConfig",
            "slaveConfig",
            "rules",
            "subconverter",
            "translation",
            "log_level",
            "user",
        ] {
            assert!(
                got.contains(&expected.to_string()),
                "缺少顶层键 {expected}，实际: {got:?}"
            );
        }
    }

    #[test]
    fn compact_json_matches_python_separators() {
        let v = parse("a: 1\nb:\n  - x\n  - y\n");
        let text = to_compact_json(&v).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(text, r#"{"a":1,"b":["x","y"]}"#);
        assert!(!text.contains(": "), "分隔符必须是 ',' 与 ':'（无空格）");
    }

    #[test]
    fn compact_json_escapes_non_ascii() {
        // Python 侧 ensure_ascii=True 会把非 ASCII 转成 \uXXXX。
        let v = Value::String("节点".into());
        let text = to_compact_json(&v).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(text, "\"\\u8282\\u70b9\"");
    }

    #[test]
    fn compact_json_escapes_astral_chars_as_surrogate_pairs() {
        // Python: json.dumps('😀') == '"\\ud83d\\ude00"'
        let v = Value::String("😀".into());
        let text = to_compact_json(&v).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(text, "\"\\ud83d\\ude00\"");
    }

    #[test]
    fn ascii_escaping_leaves_ascii_and_escapes_untouched() {
        assert_eq!(ensure_ascii_escape(r#"{"a":"b\n"}"#), r#"{"a":"b\n"}"#);
        assert_eq!(ensure_ascii_escape("a😀b"), "a\\ud83d\\ude00b");
    }
}
