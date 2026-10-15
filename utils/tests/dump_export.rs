//! 临时调试用：把 Rust 侧导出结果 dump 成文件，便于和 Python 基线做结构 diff。
#![allow(clippy::panic)]

use koipy_core::config::model::KoiConfig;
use koipy_core::config::to_canonical_json;
use serde_yaml::Value;

const INPUT: &str = include_str!("../../tests/fixtures/config_export_input.yaml");

fn scrub_font(value: &mut Value) {
    match value {
        Value::Mapping(map) => {
            if let Some(Value::Mapping(image)) = map.get_mut(Value::String("image".to_string()))
                && image.contains_key(Value::String("font".to_string()))
            {
                image.insert(Value::String("font".to_string()), Value::String("<FONT>".to_string()));
            }
            for (_, child) in map.iter_mut() {
                scrub_font(child);
            }
        }
        Value::Sequence(seq) => {
            for child in seq.iter_mut() {
                scrub_font(child);
            }
        }
        _ => {}
    }
}

fn sort_slaveid(value: &mut Value) {
    match value {
        Value::Mapping(map) => {
            if let Some(Value::Sequence(seq)) = map.get_mut(Value::String("slaveid".to_string())) {
                seq.sort_by(|a, b| a.as_str().unwrap_or_default().cmp(b.as_str().unwrap_or_default()));
            }
            for (_, child) in map.iter_mut() {
                sort_slaveid(child);
            }
        }
        Value::Sequence(seq) => {
            for child in seq.iter_mut() {
                sort_slaveid(child);
            }
        }
        _ => {}
    }
}

fn canonical(mut value: Value) -> String {
    scrub_font(&mut value);
    sort_slaveid(&mut value);
    to_canonical_json(&value).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn dump() {
    let config = KoiConfig::from_yaml_str(INPUT).unwrap_or_else(|e| panic!("{e}"));
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/export_dump");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));

    let write = |name: &str, text: String| {
        std::fs::write(dir.join(name), text).unwrap_or_else(|e| panic!("{e}"));
    };

    write(
        "to_dict_retain_raw_false.json",
        canonical(config.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"))),
    );
    write(
        "to_dict_retain_raw_true.json",
        canonical(config.to_dict_value(true).unwrap_or_else(|e| panic!("{e}"))),
    );
    let yaml_text = config.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    write(
        "to_yaml_data.json",
        canonical(serde_yaml::from_str(&yaml_text).unwrap_or_else(|e| panic!("{e}"))),
    );
    let json_text = config.to_json_string().unwrap_or_else(|e| panic!("{e}"));
    write(
        "to_json_data.json",
        canonical(serde_yaml::from_str(&json_text).unwrap_or_else(|e| panic!("{e}"))),
    );
    write(
        "safe_copy_to_dict.json",
        canonical(
            config
                .safe_copy()
                .to_dict_value(false)
                .unwrap_or_else(|e| panic!("{e}")),
        ),
    );
}
