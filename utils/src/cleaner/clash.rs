//! Parses Clash subscriptions and filters proxy nodes.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map as JsonMap, Value as JsonValue};
use serde_yaml::{Mapping, Value};

/// Pattern for pass parameters embedded in subscription comments.
const PASS_INFO_PATTERN: &str = r"(?m)^[ \t]*#!PASS-INFO[ \t]+\S+[ \t]*$";

/// Proxy protocols accepted by the cleaner.
pub const SUPPORT_PROXY_TYPE: &[&str] = &[
    "http",
    "socks5",
    "ss",
    "vmess",
    "trojan",
    "ssr",
    "vless",
    "snell",
    "hysteria",
    "hysteria2",
    "wireguard",
    "tuic",
    "direct",
    "ssh",
    "mieru",
    "anytls",
    "sudoku",
    "masque",
    "trusttunnel",
    "openvpn",
    "tailscale",
    "shadowquic",
    "x365",
    "miu",
    "ninja",
];

const MAX_NODE_NAME_LEN: usize = 128;

fn pass_info_regex() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(PASS_INFO_PATTERN).ok()).as_ref()
}

/// yaml 配置清洗。
#[derive(Debug)]
pub struct ClashCleaner {
    pub yaml: Value,
    pub unsupport_type: Vec<String>,
    pub ignore_unsupport_proxy_type: bool,
    /// Pass parameters extracted from subscription comments.
    pub pass_info: Option<String>,
}

impl ClashCleaner {
    /// Creates a cleaner for a Clash subscription.
    pub fn new(_config: Option<&str>, strict_mode: bool) -> Self {
        let mut cleaner = Self {
            yaml: Value::Mapping(Mapping::new()),
            unsupport_type: Vec::new(),
            ignore_unsupport_proxy_type: true,
            pass_info: None,
        };
        if strict_mode {
            cleaner.ignore_unsupport_proxy_type = false;
        }
        if let Some(config) = _config {
            cleaner.load(config);
        }
        if !cleaner.yaml.is_mapping() {
            cleaner.yaml = Value::Mapping(Mapping::new());
        }
        if !cleaner.yaml.as_mapping().is_none_or(Mapping::is_empty) {
            cleaner.check();
        }
        cleaner
    }

    /// Replaces each tab with two spaces before parsing YAML.
    pub fn notag(config: &str) -> String {
        config.replace('\t', "  ")
    }

    /// Reads inline text or a file and strips the byte order mark.
    pub fn read_raw_text(data: &str) -> String {
        let raw = if super::is_valid_path(data) {
            std::fs::read_to_string(data).unwrap_or_default()
        } else {
            data.to_string()
        };
        Self::strip_bom(&raw)
    }

    /// Reads the subscription as bytes.
    pub fn read_raw_bytes(data: &[u8]) -> String {
        Self::strip_bom(&String::from_utf8_lossy(data))
    }

    fn strip_bom(text: &str) -> String {
        text.strip_prefix('\u{FEFF}').unwrap_or(text).to_string()
    }

    /// Extracts pass parameters from subscription comments.
    pub fn extract_pass_info(text: &str) -> Option<String> {
        pass_info_regex()?.find(text).map(|m| m.as_str().trim().to_string())
    }

    /// Groups additional parameters by protocol.
    pub fn extras(&self) -> JsonMap<String, JsonValue> {
        let mut extra = JsonMap::new();
        if let Some(pass_info) = &self.pass_info {
            let mut ninja = JsonMap::new();
            ninja.insert("passInfo".to_string(), JsonValue::String(pass_info.clone()));
            extra.insert("ninja".to_string(), JsonValue::Object(ninja));
        }
        extra
    }

    /// Loads the subscription into the cleaner.
    pub fn load(&mut self, data: &str) {
        let raw = Self::read_raw_text(data);
        self.pass_info = Self::extract_pass_info(&raw);
        let is_path = super::is_valid_path(data);

        let parsed: Option<Value> = if is_path {
            match std::fs::read_to_string(data) {
                Ok(text) => serde_yaml::from_str(&Self::strip_bom(&text)).ok(),
                Err(error) => {
                    tracing::error!("{error}");
                    None
                }
            }
        } else {
            match serde_yaml::from_str(&raw) {
                Ok(value) => Some(value),
                Err(_) => {
                    // Retry with tabs expanded to spaces if YAML parsing fails.
                    match serde_yaml::from_str(&Self::notag(&raw)) {
                        Ok(value) => Some(value),
                        Err(error) => {
                            tracing::error!("{error}");
                            None
                        }
                    }
                }
            }
        };

        if let Some(value) = parsed {
            self.yaml = value;
        }
    }

    /// Initializes an empty mapping or validates the proxy list.
    pub fn check(&mut self) {
        if self.yaml.is_null() {
            self.yaml = Value::Mapping(Mapping::new());
            return;
        }
        self.check_proxy();
    }

    /// Replaces the subscription's proxy list.
    pub fn set_proxies(&mut self, proxyinfo: Vec<Value>) {
        if let Some(map) = self.yaml.as_mapping_mut() {
            map.insert(Value::String("proxies".to_string()), Value::Sequence(proxyinfo));
        }
    }

    fn proxies_entry(&self) -> Option<&Value> {
        self.yaml
            .as_mapping()
            .and_then(|map| map.get(Value::String("proxies".to_string())))
    }

    /// Filters unsupported proxies and preserves the input if a node lacks a required field.
    pub fn check_proxy(&mut self) {
        let mut items: Vec<Value> = match self.proxies_entry() {
            Some(Value::Sequence(seq)) => seq.clone(),
            Some(Value::Mapping(map)) => map.keys().cloned().collect(),
            Some(Value::String(text)) => text.chars().map(|c| Value::String(c.to_string())).collect(),
            Some(_) => {
                tracing::warn!("Cannot read proxy information!");
                return;
            }
            None => {
                tracing::warn!("Cannot read proxy information!");
                return;
            }
        };

        let mut newproxies: Vec<Value> = Vec::new();
        for proxy in &mut items {
            let Some(proxy_map) = proxy.as_mapping() else {
                continue;
            };

            let Some(name_value) = proxy_map.get(Value::String("name".to_string())) else {
                tracing::warn!("Cannot read proxy information!");
                return;
            };
            let Some(ptype_value) = proxy_map.get(Value::String("type".to_string())) else {
                tracing::warn!("Cannot read proxy information!");
                return;
            };
            let ptype = crate::subconvet::producers::py_str(ptype_value).to_lowercase();

            if !SUPPORT_PROXY_TYPE.contains(&ptype.as_str()) && !self.ignore_unsupport_proxy_type {
                continue;
            }

            let mut name = match name_value {
                Value::String(s) => s.clone(),
                other => {
                    // 将节点名称转为字符串
                    let name = crate::subconvet::producers::py_str(other);
                    if let Some(map) = proxy.as_mapping_mut() {
                        map.insert(Value::String("name".to_string()), Value::String(name.clone()));
                    }
                    name
                }
            };

            if name.chars().count() > MAX_NODE_NAME_LEN {
                name = name.chars().take(MAX_NODE_NAME_LEN - 4).collect::<String>() + "...";
                tracing::warn!("The node name is too long, it will be truncated to {MAX_NODE_NAME_LEN}.");
                if let Some(map) = proxy.as_mapping_mut() {
                    map.insert(Value::String("name".to_string()), Value::String(name.clone()));
                }
            }

            newproxies.push(proxy.clone());
        }

        if let Some(map) = self.yaml.as_mapping_mut() {
            map.insert(Value::String("proxies".to_string()), Value::Sequence(newproxies));
        }
    }

    /// Reads the subscription's DNS settings.
    pub fn dns(&self) -> Value {
        self.yaml
            .as_mapping()
            .and_then(|map| map.get(Value::String("dns".to_string())))
            .cloned()
            .unwrap_or_else(|| Value::Mapping(Mapping::new()))
    }

    /// Reads the subscription's host mappings.
    pub fn hosts(&self) -> Value {
        self.yaml
            .as_mapping()
            .and_then(|map| map.get(Value::String("hosts".to_string())))
            .cloned()
            .unwrap_or_else(|| Value::Mapping(Mapping::new()))
    }

    /// Returns the configured proxies.
    pub fn get_proxies(&self) -> Vec<Value> {
        match self.proxies_entry() {
            Some(Value::Sequence(seq)) => seq.clone(),
            Some(_) => Vec::new(),
            None => {
                tracing::warn!("读取节点信息失败！");
                Vec::new()
            }
        }
    }

    /// Lists proxy names in subscription order.
    pub fn nodes_name(&self) -> Option<Vec<String>> {
        let Some(Value::Sequence(seq)) = self.proxies_entry() else {
            return None;
        };
        let mut lis = Vec::new();
        for item in seq {
            match item {
                Value::Mapping(map) => {
                    let name = map.get(Value::String("name".to_string()))?;
                    lis.push(crate::subconvet::producers::py_str(name));
                }
                _ => return None,
            }
        }
        Some(lis)
    }

    /// Filters nodes by name and leaves the list unchanged for invalid patterns.
    pub fn node_filter(&mut self, include: &str, exclude: &str, issave: bool) -> Option<Vec<String>> {
        tracing::debug!("Node filter text>> included: {include}, excluded: {exclude}");
        let nodelist = self.get_proxies();

        let pattern1 = match compile_pattern(include) {
            Ok(pattern) => pattern,
            Err(_) => {
                tracing::error!("Regular Error. Please check the regular expression!");
                return self.nodes_name();
            }
        };
        let pattern2 = match compile_pattern(exclude) {
            Ok(pattern) => pattern,
            Err(_) => {
                tracing::error!("Regular Error. Please check the regular expression!");
                return self.nodes_name();
            }
        };

        let mut result: Vec<Value> = Vec::new();
        match &pattern1 {
            None => result = nodelist,
            Some(pattern) => {
                for node in &nodelist {
                    match node_name_for_regex(node) {
                        Some(name) => {
                            if pattern.is_match(&name) {
                                result.push(node.clone());
                            }
                        }
                        None => result.push(node.clone()),
                    }
                }
            }
        }

        let mut result2: Vec<Value> = Vec::new();
        match &pattern2 {
            None => result2 = result,
            Some(pattern) => {
                for node in &result {
                    if let Some(name) = node_name_for_regex(node)
                        && !pattern.is_match(&name)
                    {
                        result2.push(node.clone());
                    }
                }
            }
        }

        if let Some(map) = self.yaml.as_mapping_mut() {
            map.insert(Value::String("proxies".to_string()), Value::Sequence(result2));
        }
        if issave {
            let _ = self.save("./sub.yaml");
        }
        None
    }

    /// Writes the cleaned subscription to disk.
    pub fn save(&self, save_path: &str) -> std::io::Result<()> {
        let content = super::super::subconvet::yaml_dump::dump(
            &self.yaml,
            super::super::subconvet::yaml_dump::YamlDumpOptions {
                allow_unicode: false,
                sort_keys: true,
            },
        );
        std::fs::write(save_path, content)
    }
}

fn compile_pattern(pattern: &str) -> Result<Option<regex::Regex>, regex::Error> {
    if pattern.is_empty() {
        Ok(None)
    } else {
        Ok(Some(regex::Regex::new(pattern)?))
    }
}

/// Extracts the node name used for pattern matching.
fn node_name_for_regex(node: &Value) -> Option<String> {
    let map = node.as_mapping()?;
    match map.get(Value::String("name".to_string())) {
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => None,
        None => Some(String::new()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn whitelist_and_name_truncation() {
        let yaml = "proxies:\n  - name: 12345\n    type: ss\n    server: a.com\n    port: 443\n  - name: bad\n    type: foobar\n    server: b.com\n    port: 443\n";
        let cleaner = ClashCleaner::new(Some(yaml), false);
        let names = cleaner.nodes_name().unwrap();
        // 非字符串名转字符串；宽松模式下不支持的类型保留
        assert_eq!(names, vec!["12345", "bad"]);
    }

    #[test]
    fn strict_mode_drops_unsupported_types() {
        let yaml = "proxies:\n  - name: a\n    type: ss\n    server: a.com\n    port: 443\n  - name: bad\n    type: foobar\n    server: b.com\n    port: 443\n";
        let cleaner = ClashCleaner::new(Some(yaml), true);
        assert_eq!(cleaner.nodes_name().unwrap(), vec!["a"]);
    }

    #[test]
    fn missing_name_aborts_whole_cleaning() {
        let yaml = "proxies:\n  - type: ss\n    server: a.com\n    port: 443\n  - name: kept\n    type: vmess\n    server: b.com\n    port: 443\n";
        let cleaner = ClashCleaner::new(Some(yaml), false);
        // proxies 保持原样
        let proxies = cleaner.get_proxies();
        assert_eq!(proxies.len(), 2);
    }

    #[test]
    fn long_name_truncated_to_128() {
        let long = "很长的名字".repeat(30);
        let yaml = format!("proxies:\n  - name: \"{long}\"\n    type: ss\n    server: a.com\n    port: 443\n");
        let cleaner = ClashCleaner::new(Some(&yaml), false);
        let names = cleaner.nodes_name().unwrap();
        assert_eq!(names[0].chars().count(), 127);
        assert!(names[0].ends_with("..."));
    }

    #[test]
    fn non_list_proxies_handled() {
        let cleaner = ClashCleaner::new(Some("proxies: not-a-list\n"), false);
        assert!(cleaner.get_proxies().is_empty());
        let cleaner = ClashCleaner::new(Some("port: 7890\n"), false);
        assert!(cleaner.get_proxies().is_empty());
    }

    #[test]
    fn node_filter_include_exclude() {
        let yaml = "proxies:\n  - name: HK-01\n    type: ss\n    server: a.com\n    port: 443\n  - name: US-01\n    type: ss\n    server: b.com\n    port: 443\n  - name: HK-02\n    type: ss\n    server: c.com\n    port: 443\n";
        let mut cleaner = ClashCleaner::new(Some(yaml), false);
        cleaner.node_filter("HK", "02", false);
        assert_eq!(cleaner.nodes_name().unwrap(), vec!["HK-01"]);
    }

    #[test]
    fn node_filter_invalid_regex_returns_names() {
        let yaml = "proxies:\n  - name: HK-01\n    type: ss\n    server: a.com\n    port: 443\n";
        let mut cleaner = ClashCleaner::new(Some(yaml), false);
        let out = cleaner.node_filter("(?P<x>a)\\1", "", false);
        assert_eq!(out, Some(vec!["HK-01".to_string()]));
        assert_eq!(cleaner.nodes_name().unwrap(), vec!["HK-01"]);
    }

    #[test]
    fn dns_and_hosts_defaults() {
        let yaml = "port: 7890\ndns:\n  enable: true\n";
        let cleaner = ClashCleaner::new(Some(yaml), false);
        assert!(cleaner.dns().as_mapping().is_some());
        assert!(cleaner.hosts().as_mapping().unwrap().is_empty());
    }

    #[test]
    fn tab_yaml_retried_with_replacement() {
        let yaml = "proxies:\n\t- name: a\n\t  type: ss\n";
        let cleaner = ClashCleaner::new(Some(yaml), false);
        assert_eq!(cleaner.nodes_name().unwrap(), vec!["a"]);
    }

    #[test]
    fn scalar_root_becomes_empty() {
        let cleaner = ClashCleaner::new(Some("just a string"), false);
        assert!(cleaner.yaml.as_mapping().unwrap().is_empty());
    }

    #[test]
    fn pass_info_takes_first_matching_comment() {
        let raw = "# other\n  \t#!PASS-INFO first\n#!PASS-INFO second\nproxies: []\n";
        let cleaner = ClashCleaner::new(Some(raw), false);
        assert_eq!(cleaner.pass_info.as_deref(), Some("#!PASS-INFO first"));
        assert_eq!(
            cleaner.extras()["ninja"]["passInfo"],
            JsonValue::String("#!PASS-INFO first".into())
        );
    }

    #[test]
    fn pass_info_rejects_malformed_lines() {
        for raw in [
            "#!PASS-INFO\n",
            "#!PASS-INFO a b\n",
            "proxies: [] #!PASS-INFO x\n",
            "#!PASS-INFO a\r\n",
        ] {
            assert_eq!(ClashCleaner::extract_pass_info(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn extras_empty_without_pass_info() {
        let cleaner = ClashCleaner::new(Some("proxies: []\n"), false);
        assert!(cleaner.extras().is_empty());
    }

    #[test]
    fn raw_bytes_strip_bom_and_replace_invalid_utf8() {
        assert_eq!(
            ClashCleaner::read_raw_bytes(b"\xef\xbb\xbf#!PASS-INFO bom\n"),
            "#!PASS-INFO bom\n"
        );
        assert_eq!(
            ClashCleaner::read_raw_bytes(b"#!PASS-INFO \xff"),
            "#!PASS-INFO \u{fffd}"
        );
    }

    #[test]
    fn ninja_is_whitelisted() {
        assert!(SUPPORT_PROXY_TYPE.contains(&"ninja"));
    }
}
