//! Checks error locations and atomic configuration saves.
#![allow(clippy::panic, clippy::unwrap_used)]

use koipy_core::config::model::KoiConfig;
use koipy_core::error::Error;

#[test]
fn parse_error_carries_location_and_snippet() {
    let text = "bot:\n  bot-token: abc\n  bad: [1, 2\n";
    let err = KoiConfig::from_yaml_str(text).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("第"), "缺少行号: {msg}");
    assert!(msg.contains("行"), "缺少行号: {msg}");
    assert!(msg.contains("列"), "缺少列号: {msg}");
    assert!(msg.contains(">"), "缺少高亮行: {msg}");
    assert!(msg.contains("^"), "缺少插入符: {msg}");
    let Error::ConfigParse(inner) = err else {
        panic!("应当是 ConfigParse 错误，实际: {err:?}");
    };
    assert!(inner.line.is_some());
    assert!(inner.column.is_some());
    assert_eq!(inner.source, "<memory>");
    assert!(inner.snippet.is_some());
}

#[test]
fn named_source_appears_in_error() {
    let text = "rules: [\n";
    let err = KoiConfig::from_yaml_str_named(text, "config.yaml").unwrap_err();
    assert!(err.to_string().contains("config.yaml"));
}

#[test]
fn save_writes_atomically_and_keeps_backup() {
    let dir = std::env::temp_dir().join(format!("koipy-cfg-atom-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("config.yaml");
    let backup = dir.join("config.yaml.backup");
    std::fs::write(&path, "# 原始配置\n").unwrap();

    KoiConfig::default().save(&path).unwrap();

    assert!(backup.exists(), "备份文件应保留");
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "# 原始配置\n");
    assert!(KoiConfig::from_yaml_str(&std::fs::read_to_string(&path).unwrap()).is_ok());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "临时文件未清理: {leftovers:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
