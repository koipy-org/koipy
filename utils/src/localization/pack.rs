//! Loads, merges, and formats language pack entries.

use std::path::Path;

use indexmap::IndexMap;
use serde_yaml::Value;

use crate::error::{Error, Result};

use super::parser::{LocMetadata, parse_loc};

/// 把 YAML 键规范化成属性名：`-` -> `_`。
pub fn normalize_key(key: &str) -> String {
    key.replace('-', "_")
}

/// 反向规范化：`_` -> `-`，用于写回资源文件。
pub fn denormalize_key(key: &str) -> String {
    key.replace('_', "-")
}

/// 一个语言包。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LanguagePack {
    entries: IndexMap<String, String>,
}

impl LanguagePack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a language pack from YAML.
    pub fn from_yaml_str(text: &str) -> Result<Self> {
        let value: Value = serde_yaml::from_str(text)?;
        let Value::Mapping(map) = value else {
            return Err(Error::Localization("语言包根节点必须是映射".to_string()));
        };

        let mut entries = IndexMap::with_capacity(map.len());
        for (k, v) in map {
            let Value::String(key) = k else {
                continue;
            };
            entries.insert(normalize_key(&key), stringify(&v));
        }
        Ok(Self { entries })
    }

    /// 从 YAML 文件加载。
    pub fn from_yaml_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        Self::from_yaml_str(&text)
    }

    /// 按键取原始文案（键使用下划线形式，如 `Export_NodeName`）。
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// 取文案，缺失时返回调用方给的兜底值。
    pub fn get_or<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.get(key).unwrap_or(fallback)
    }

    /// Applies this pack's entries over a fallback pack.
    pub fn merge_over(&mut self, other: &LanguagePack) {
        for (k, v) in &other.entries {
            self.entries.insert(k.clone(), v.clone());
        }
    }

    /// Renders a translated message with the supplied arguments.
    pub fn render(&self, key: &str, args: &[String]) -> LocMetadata {
        match self.get(key) {
            Some(raw) => parse_loc(raw, args),
            None => LocMetadata::default(),
        }
    }

    /// 只要纯文本。
    pub fn text(&self, key: &str, args: &[String]) -> String {
        self.render(key, args).text
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 迭代全部键（下划线形式）。
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.keys()
    }

    /// Serializes the language pack as YAML.
    pub fn to_yaml(&self) -> Result<String> {
        let mut map = serde_yaml::Mapping::new();
        for (k, v) in &self.entries {
            map.insert(Value::String(denormalize_key(k)), Value::String(v.clone()));
        }
        serde_yaml::to_string(&Value::Mapping(map)).map_err(Error::from)
    }
}

fn stringify(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZH_CN: &str = include_str!("../../../resources/localization/zh-CN.yml");
    const EN_US: &str = include_str!("../../../resources/localization/en-us.yml");

    fn zh() -> LanguagePack {
        LanguagePack::from_yaml_str(ZH_CN).unwrap_or_else(|e| panic!("zh-CN 必须可解析: {e}"))
    }

    fn en() -> LanguagePack {
        LanguagePack::from_yaml_str(EN_US).unwrap_or_else(|e| panic!("en-us 必须可解析: {e}"))
    }

    #[test]
    fn key_normalization_round_trip() {
        assert_eq!(normalize_key("Export-NodeName"), "Export_NodeName");
        assert_eq!(
            normalize_key("NetworkMetrics-std-dev-rtt"),
            "NetworkMetrics_std_dev_rtt"
        );
        assert_eq!(
            denormalize_key("NetworkMetrics_std_dev_rtt"),
            "NetworkMetrics-std-dev-rtt"
        );
    }

    #[test]
    fn loads_real_resource_files() {
        let zh = zh();
        assert!(zh.len() > 400, "zh-CN 键数量异常: {}", zh.len());
        assert_eq!(
            zh.get("Export_NodeName"),
            Some("节点名称"),
            "节点名称文案必须与原版一致"
        );
        assert_eq!(zh.get("Export_AS"), Some("AS编号"));
    }

    #[test]
    fn en_us_misses_exactly_the_known_untranslated_keys() {
        // Track the DNS labels missing from the English language pack.
        let zh = zh();
        let en = en();

        let mut missing: Vec<String> = zh.keys().filter(|k| en.get(k).is_none()).cloned().collect();
        missing.sort();
        assert_eq!(
            missing,
            vec!["dns_ok".to_string(), "dns_ok2".to_string()],
            "en-us.yml 与 zh-CN.yml 的键差异发生变化，请核对上游是否已补齐翻译"
        );

        let extra: Vec<&String> = en.keys().filter(|k| zh.get(k).is_none()).collect();
        assert!(extra.is_empty(), "en-us.yml 出现了 zh-CN 没有的键: {extra:?}");
    }

    #[test]
    fn all_raw_values_are_yaml_strings() {
        for (name, text) in [("zh-CN", ZH_CN), ("en-us", EN_US)] {
            let value: Value = serde_yaml::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            let Value::Mapping(map) = value else {
                panic!("{name}: 根节点必须是映射");
            };
            for (k, v) in &map {
                assert!(
                    matches!(v, Value::String(_)),
                    "{name}: 键 {k:?} 的值不是字符串（实际 {v:?}），与原版假设不符"
                );
            }
        }
    }

    #[test]
    fn values_are_localized_differently() {
        assert_eq!(zh().get("Export_NodeName"), Some("节点名称"));
        assert_eq!(en().get("Export_NodeName"), Some("Node Name"));
    }

    #[test]
    fn merge_over_keeps_missing_keys_from_previous_pack() {
        let mut base = LanguagePack::from_yaml_str("a: 1\nb: 2\n").unwrap_or_else(|e| panic!("{e}"));
        let overlay = LanguagePack::from_yaml_str("b: 3\n").unwrap_or_else(|e| panic!("{e}"));
        base.merge_over(&overlay);
        assert_eq!(base.get("a"), Some("1"), "缺失的键必须保留旧值");
        assert_eq!(base.get("b"), Some("3"));
    }

    #[test]
    fn render_applies_markup_and_placeholders() {
        let pack = LanguagePack::from_yaml_str("greet: '{c:primary}hi %1{}'\n").unwrap_or_else(|e| panic!("{e}"));
        let meta = pack.render("greet", &["world".to_string()]);
        assert_eq!(meta.text, "hi world");
        assert_eq!(meta.semantic_color(), Some("primary"));
    }

    #[test]
    fn missing_key_renders_empty() {
        let pack = zh();
        assert_eq!(pack.text("NoSuchKey", &[]), "");
        assert_eq!(pack.get("NoSuchKey"), None);
    }

    #[test]
    fn non_string_scalars_are_stringified() {
        let pack = LanguagePack::from_yaml_str("a: 1\nb: true\nc: null\n").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pack.get("a"), Some("1"));
        assert_eq!(pack.get("b"), Some("true"));
        assert_eq!(pack.get("c"), Some(""));
    }

    #[test]
    fn yaml_export_uses_dashed_keys() {
        let pack = LanguagePack::from_yaml_str("Export-NodeName: x\n").unwrap_or_else(|e| panic!("{e}"));
        let out = pack.to_yaml().unwrap_or_else(|e| panic!("{e}"));
        assert!(out.contains("Export-NodeName"), "写回时键必须还原为连字符形式: {out}");
    }

    #[test]
    fn round_trip_preserves_all_entries() {
        let pack = zh();
        let text = pack.to_yaml().unwrap_or_else(|e| panic!("{e}"));
        let again = LanguagePack::from_yaml_str(&text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pack, again, "导出再导入必须完全一致");
    }

    #[test]
    fn root_must_be_mapping() {
        assert!(LanguagePack::from_yaml_str("- a\n- b\n").is_err());
        assert!(LanguagePack::from_yaml_str("just a string").is_err());
    }
}
