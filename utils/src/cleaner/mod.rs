//! Clash 清洗、订阅转换 URL 拼接与任务结果清洗，对应 Python 的 `utils/cleaner.py`。
//!
//! 范围说明：
//! - [`clash`]：`ClashCleaner` + `ArgCleaner`；
//! - [`result`]：`ResultCleaner` 的任务结果路径（`start`/`sort`/`padding`/
//!   `format_size`/`calc_used`/`koipy_summary`/`normalize_proxy_type`）。
//!   `cleaning_geo*` / `ip_mask` 因依赖后端调度结构，落在 `bot/src/backend/geo.rs`。
//! - `unzip` 在原仓库无任何调用方（死代码），未移植。
//!
//! `subconverter` / `substore` 是远程 HTTP 服务：这里只移植 URL / 参数构造与
//! 模式选择的纯函数部分，HTTP 请求留给订阅拉取层（SUB-01）。

pub mod clash;
pub mod result;

pub use clash::ClashCleaner;
pub use result::ResultCleaner;

use std::sync::OnceLock;

use percent_encoding::{AsciiSet, utf8_percent_encode};
use regex::Regex;
use serde_json::json;
use serde_yaml::{Mapping, Value};

use crate::config::{SubConverterCfg, sort_alias};

// ---------------------------------------------------------------- ArgCleaner

/// 对应 `ArgCleaner`。原版把 `string` 挂在实例上，这里直接用自由函数。
#[derive(Debug)]
pub struct ArgCleaner;

impl ArgCleaner {
    /// 对应 `ArgCleaner.getarg`。
    pub fn getarg(string: Option<&str>, sep: &str) -> Vec<String> {
        match string {
            None => Vec::new(),
            Some(s) => s
                .trim()
                .split(sep)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }

    /// 对应 `ArgCleaner.getall`。
    pub fn getall(instance_string: Option<&str>, string: Option<&str>) -> Option<Vec<String>> {
        let source = match string {
            Some(s) => s,
            None => instance_string?,
        };
        Some(
            source
                .trim()
                .split(' ')
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect(),
        )
    }

    /// 对应 `ArgCleaner.remove_standalone_mention`。
    pub fn remove_standalone_mention(text: Option<&str>, username: Option<&str>) -> Option<Vec<String>> {
        Self::remove_standalone_mentions(text, username.as_slice())
    }

    pub fn remove_standalone_mentions(text: Option<&str>, usernames: &[impl AsRef<str>]) -> Option<Vec<String>> {
        let usernames: Vec<_> = usernames
            .iter()
            .map(|name| name.as_ref().trim_start_matches('@'))
            .filter(|name| !name.is_empty())
            .collect();
        let mut matched = false;
        let remaining = text
            .unwrap_or("")
            .split_whitespace()
            .filter_map(|token| {
                if let Some(target) = token.strip_prefix('@')
                    && usernames.iter().any(|name| name.eq_ignore_ascii_case(target))
                {
                    matched = true;
                    return None;
                }
                Some(token.to_owned())
            })
            .collect();
        matched.then_some(remaining)
    }
}

// ---------------------------------------------------------------- parse_url / parse_site

#[allow(clippy::expect_used)]
fn url_pattern() -> &'static Regex {
    static URL_PATTERN: OnceLock<Regex> = OnceLock::new();
    URL_PATTERN.get_or_init(|| {
        // 对应 URL_PATTERN = https?://(?:[a-zA-Z]|\d|[$-_@.&+]|[!*,]|[\w\u4e00-\u9fa5])+
        Regex::new(r"https?://(?:[a-zA-Z]|\d|[$-_@.&+]|[!*,]|[\w\x{4e00}-\x{9fa5}])+")
            .expect("URL_PATTERN 是静态正则，必须可编译")
    })
}

/// 对应 `parse_url`：确保返回 HTTP 订阅地址。
pub fn parse_url(string: &str, subcvtconf: Option<&SubConverterCfg>) -> Option<String> {
    if string.is_empty() {
        return None;
    }
    if let Some(m) = url_pattern().find(string) {
        return Some(m.as_str().to_string());
    }

    let args = ArgCleaner::getarg(Some(string), " ");
    let protocol_link = if args.len() > 1 {
        args[1].clone()
    } else if !string.starts_with('/') {
        string.trim().to_string()
    } else {
        String::new()
    };

    match subcvtconf {
        Some(conf) if conf.enable => {
            if conf.islocal() {
                return Some(protocol_link);
            }
            let new_link = protocol_join(&protocol_link, conf);
            if new_link.is_empty() { None } else { Some(new_link) }
        }
        _ => None,
    }
}

fn sha1_hex(data: &str) -> String {
    use sha1::Digest as _;
    let mut hasher = sha1::Sha1::new();
    hasher.update(data.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 对应 `parse_site`：把订阅地址解析成用于展示的站点名。
pub fn parse_site(suburl: &str) -> String {
    if suburl.is_empty() {
        return String::new();
    }
    let Some(m) = url_pattern().find(suburl) else {
        // 对应 except IndexError 分支
        let args = ArgCleaner::getarg(Some(suburl), " ");
        let protocol_link = if args.len() > 1 {
            args[1].clone()
        } else if !suburl.starts_with('/') {
            suburl.trim().to_string()
        } else {
            String::new()
        };
        let digest = sha1_hex(&protocol_link);
        return format!("ID-{}", &digest[..8]);
    };

    let suburl_matched = m.as_str();
    let netloc_full = netloc_of(suburl_matched);
    let netloc_list: Vec<&str> = netloc_full.split('.').collect();
    if netloc_list.len() > 1 {
        let mut site = "*.".repeat(netloc_list.len() - 1);
        site.push_str(netloc_list[netloc_list.len() - 1]);
        site
    } else if Regex::new(r"^\[.*\]:\d+$").is_ok_and(|re| re.is_match(&netloc_full)) {
        let digest = sha1_hex(&netloc_full);
        format!("ID-{}", &digest[..8])
    } else {
        String::new()
    }
}

/// Python `urlparse(url).netloc`：scheme 之后的 authority（原样大小写与 userinfo）。
pub(crate) fn netloc_of(url: &str) -> String {
    let after_scheme = match url.find("://") {
        Some(idx) => &url[idx + 3..],
        None => url,
    };
    let end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    after_scheme[..end].to_string()
}

// ---------------------------------------------------------------- parse_command_option

/// 对应 `parse_command_option`：解析指令中的 `?k=v&k=v` 选项段。
///
/// 返回 `serde_json::Value::Object`（workspace 已开 `preserve_order`），
/// 值类型与 Python 一致：thread/duration 是 int、realtime/nocvt 是 bool、
/// script 是 list、其余是 str / list[str]。
pub fn parse_command_option(command: &str) -> serde_json::Value {
    const MATCH_OPTION: &[&str] = &[
        "s", "slave", "r", "rule", "sort", "thread", "t", "include", "exclude", "duration", "d", "script", "output",
        "realtime", "nocvt", "slaves", "sg",
    ];

    let command_option_str = match command.find('?') {
        Some(idx) => &command[idx + 1..],
        None => "",
    };

    let mut command_option = serde_json::Map::new();
    let mut slave_ids: Vec<String> = Vec::new();

    let append_slave_ids = |slave_ids: &mut Vec<String>, raw_value: &str| {
        for v in raw_value.split(',') {
            let sid = v.trim();
            if !sid.is_empty() {
                slave_ids.push(sid.to_string());
            }
        }
    };

    for c in command_option_str.split('&') {
        let parts: Vec<&str> = c.split('=').collect();
        if parts.len() != 2 {
            continue;
        }
        let (key, value) = (parts[0], parts[1]);
        if key == "s" || key == "slave" || key == "slaves" || key == "sg" {
            append_slave_ids(&mut slave_ids, value);
        } else if key == "r" {
            command_option.insert("rule".to_string(), json!(value));
        } else if key == "thread" || key == "t" {
            if let Ok(thread_num) = value.parse::<i64>() {
                command_option.insert("thread".to_string(), json!(thread_num));
            }
        } else if key == "duration" || key == "d" {
            if let Ok(duration) = value.parse::<i64>()
                && 0 < duration
                && duration <= 60
            {
                command_option.insert("duration".to_string(), json!(duration));
            }
        } else if key == "realtime" {
            match value.to_lowercase().as_str() {
                "true" => {
                    command_option.insert("realtime".to_string(), json!(true));
                }
                "false" => {
                    command_option.insert("realtime".to_string(), json!(false));
                }
                _ => {}
            }
        } else if key == "nocvt" {
            match value.to_lowercase().as_str() {
                "true" => {
                    command_option.insert("nocvt".to_string(), json!(true));
                }
                "false" => {
                    command_option.insert("nocvt".to_string(), json!(false));
                }
                _ => {}
            }
        } else if key == "script" {
            let scripts: Vec<serde_json::Value> = value.split(',').map(|s| json!(s)).collect();
            command_option.insert("script".to_string(), serde_json::Value::Array(scripts));
        } else if key == "sort" {
            // 原版：sort 值不在 SORT_STR_MAP 时会落到 match_option 分支，原样保留
            if let Some(alias) = sort_alias(&value.to_lowercase()) {
                command_option.insert("sort".to_string(), json!(alias));
            } else {
                command_option.insert(key.to_string(), json!(value));
            }
        } else if MATCH_OPTION.contains(&key) {
            command_option.insert(key.to_string(), json!(value));
        }
    }

    if !slave_ids.is_empty() {
        let deduped: Vec<String> = {
            let mut seen = std::collections::HashSet::new();
            slave_ids
                .iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect()
        };
        command_option.insert(
            "slaves".to_string(),
            serde_json::Value::Array(deduped.iter().map(|s| json!(s)).collect()),
        );
        command_option.insert("slave".to_string(), json!(deduped[0]));
    }

    serde_json::Value::Object(command_option)
}

// ---------------------------------------------------------------- sub_convert 流水线

fn defaults_of(subcvtconf: &SubConverterCfg) -> Mapping {
    match &subcvtconf.defaults {
        Value::Mapping(map) => map.clone(),
        _ => Mapping::new(),
    }
}

/// 对应 `_pick_default`：按 5 种键名变体查找第一个非空值。
fn pick_default(defaults: &Mapping, key: &str, fallback: &str) -> Value {
    let capitalize = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    };
    let uncapitalize = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    };
    let candidates = [
        key.to_string(),
        key.to_lowercase(),
        key.to_uppercase(),
        capitalize(key),
        uncapitalize(key),
    ];
    for candidate in &candidates {
        if let Some(value) = defaults.get(Value::String(candidate.clone())) {
            // Python 判断是 `value is not None and value != ""`：0 / false 都算有效。
            let valid = !matches!(value, Value::Null) && !matches!(value, Value::String(s) if s.is_empty());
            if valid {
                return value.clone();
            }
        }
    }
    Value::String(fallback.to_string())
}

/// 对应 `_resolve_mode`。
fn resolve_mode(subcvtconf: &SubConverterCfg) -> String {
    let mode = subcvtconf.mode.trim();
    if !mode.is_empty() {
        return mode.to_lowercase();
    }
    "subconverter".to_string()
}

/// 对应 `_resolve_host_port`。
fn resolve_host_port(subcvtconf: &SubConverterCfg, defaults: &Mapping) -> (String, String) {
    let mode = resolve_mode(subcvtconf);
    let default_host = "127.0.0.1";
    let mut default_port = if mode == "substore" { "3000" } else { "25500" };
    let template_backend = subcvtconf.template.backend.as_str();
    if mode != "substore" && template_backend.contains("/download/sub") {
        // 模板已明确是 /download/sub 风格入口，未显式填写端口时默认走 3000
        default_port = "3000";
    }

    let host = py_value_string(&pick_default(defaults, "host", default_host));
    let port = py_value_string(&pick_default(defaults, "port", default_port));
    (host, port)
}

/// 对应 `_resolve_scheme`。
fn resolve_scheme(subcvtconf: &SubConverterCfg, defaults: &Mapping) -> String {
    let template_backend = subcvtconf.template.backend.as_str();
    let parsed = crate::subconvet::util::urlsplit(template_backend);
    if !parsed.scheme.is_empty() {
        return parsed.scheme;
    }
    py_value_string(&pick_default(defaults, "scheme", "http"))
}

/// 对应 `_resolve_target`。
fn resolve_target(subcvtconf: &SubConverterCfg, defaults: &Mapping) -> String {
    let mode = resolve_mode(subcvtconf);
    let template_backend = subcvtconf.template.backend.as_str();
    let fallback_target = if subcvtconf.islocal() || mode == "substore" || template_backend.contains("/download/sub") {
        "ClashMeta"
    } else {
        "clash"
    };
    py_value_string(&pick_default(defaults, "target", fallback_target))
}

fn py_value_string(value: &Value) -> String {
    crate::subconvet::producers::py_str(value)
}

/// 对应 `_register_placeholder`。
fn register_placeholder(placeholders: &mut Vec<(String, String)>, key: &str, value: Option<&Value>) {
    if key.is_empty() {
        return;
    }
    let value_str = match value {
        None => String::new(),
        Some(v) => py_value_string(v),
    };

    let capitalize = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    };
    let uncapitalize = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    };

    // Python 用 set 存变体（顺序不确定）；这里用固定顺序，值全部相同，
    // 只有当占位符键互为前缀子串时才会影响替换结果（实测模板不会出现该形态）。
    let mut variants: Vec<String> = vec![
        key.to_string(),
        key.to_lowercase(),
        key.to_uppercase(),
        capitalize(key),
        uncapitalize(key),
    ];
    let parts: Vec<String> = regex::Regex::new(r"[_\-]+")
        .map(|re| re.split(key).filter(|p| !p.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    if !parts.is_empty() {
        let pascal: String = parts.iter().map(|p| capitalize(p)).collect();
        variants.push(pascal.clone());
        variants.push(uncapitalize(&pascal));
    }

    let mut seen = std::collections::HashSet::new();
    for k in variants {
        if seen.insert(k.clone()) {
            placeholders.push((k.clone(), value_str.clone()));
            placeholders.push((format!("Encoded{k}"), percent_encode_utf8(&value_str)));
        }
    }
}

fn percent_encode_utf8(value: &str) -> String {
    // Python `urllib.parse.quote(value, encoding="utf-8")`：safe='/'。
    const SET: &AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~')
        .remove(b'/');
    utf8_percent_encode(value, SET).to_string()
}

/// 对应 `_build_placeholders`。
fn build_placeholders(suburl: &str, subcvtconf: &SubConverterCfg) -> Vec<(String, String)> {
    let defaults = defaults_of(subcvtconf);
    let (host, port) = resolve_host_port(subcvtconf, &defaults);
    let scheme = resolve_scheme(subcvtconf, &defaults);
    let target = resolve_target(subcvtconf, &defaults);
    let mode = resolve_mode(subcvtconf);

    let mut placeholders: Vec<(String, String)> = Vec::new();
    register_placeholder(&mut placeholders, "Mode", Some(&Value::String(mode)));
    register_placeholder(&mut placeholders, "Scheme", Some(&Value::String(scheme)));
    register_placeholder(&mut placeholders, "Host", Some(&Value::String(host)));
    register_placeholder(&mut placeholders, "Port", Some(&Value::String(port)));
    register_placeholder(&mut placeholders, "Target", Some(&Value::String(target)));
    register_placeholder(&mut placeholders, "URL", Some(&Value::String(suburl.to_string())));
    register_placeholder(&mut placeholders, "Content", Some(&Value::String(suburl.to_string())));

    for (key, value) in defaults.iter() {
        let key_str = match key {
            Value::String(s) => s.clone(),
            other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
        };
        register_placeholder(&mut placeholders, &key_str, Some(value));
    }

    // dict 赋值语义：同键后写覆盖前写（保持首次插入位置）。这里变体不会重复注册，
    // 但 defaults 里的键可能与内置键重名，需要按「后者覆盖」处理并保持首次位置。
    let mut out: Vec<(String, String)> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (k, v) in placeholders {
        match index.get(&k) {
            Some(&i) => out[i].1 = v,
            None => {
                index.insert(k.clone(), out.len());
                out.push((k, v));
            }
        }
    }
    out
}

/// 对应 `_render_backend_template`。
fn render_backend_template(suburl: &str, subcvtconf: &SubConverterCfg) -> String {
    let template = subcvtconf.template.backend.as_str();
    if template.trim().is_empty() {
        return String::new();
    }

    let mut rendered = template.to_string();
    for (key, value) in build_placeholders(suburl, subcvtconf) {
        rendered = rendered.replace(&format!("${key}"), &value);
    }
    rendered
}

/// 对应 `protocol_join`。
pub fn protocol_join(protocol_link: &str, subcvtconf: &SubConverterCfg) -> String {
    if protocol_link.is_empty() {
        return String::new();
    }
    if !subcvtconf.enable {
        return String::new();
    }
    if subcvtconf.islocal() {
        return protocol_link.to_string();
    }
    let res: Vec<&str> = protocol_link.split("://").collect();
    if res.len() != 2 {
        return String::new();
    }
    if res[0].is_empty() {
        return String::new();
    }

    render_backend_template(protocol_link, subcvtconf)
}

/// 对应 `sub_convert`：订阅转换 URL 拼接（builtin / subconverter / substore 三种模式）。
pub fn sub_convert(suburl: &str, subcvtconf: &SubConverterCfg) -> String {
    if suburl.is_empty() {
        return String::new();
    }
    if !subcvtconf.enable {
        return String::new();
    }
    if subcvtconf.islocal() {
        return suburl.to_string();
    }
    let parsed = crate::subconvet::util::urlsplit(suburl);
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return protocol_join(suburl, subcvtconf);
    }

    render_backend_template(suburl, subcvtconf)
}

// ---------------------------------------------------------------- hide_sensitive_address / is_valid_path

#[allow(clippy::expect_used)]
fn hide_patterns() -> &'static (Regex, Regex, Regex) {
    static PATTERNS: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let ipv4 = Regex::new(
            r"\b(?:(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\.){3}(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\b",
        )
        .expect("ipv4 pattern 必须可编译");
        let ipv6 = Regex::new(
            r"(?:(?:[0-9a-fA-F]{1,4}:){7,7}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){1,7}:|(?:[0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){1,5}(?::[0-9a-fA-F]{1,4}){1,2}|(?:[0-9a-fA-F]{1,4}:){1,4}(?::[0-9a-fA-F]{1,4}){1,3}|(?:[0-9a-fA-F]{1,4}:){1,3}(?::[0-9a-fA-F]{1,4}){1,4}|(?:[0-9a-fA-F]{1,4}:){1,2}(?::[0-9a-fA-F]{1,4}){1,5}|[0-9a-fA-F]{1,4}:(?:(?::[0-9a-fA-F]{1,4}){1,6})|:(?:(?::[0-9a-fA-F]{1,4}){1,7}|:)|fe80:(?::[0-9a-fA-F]{0,4}){0,4}%[0-9a-zA-Z]{1,}|::(?:ffff(?::0{1,4}){0,1}:){0,1}(?:(?:25[0-5]|(?:2[0-4]|1{0,1}[0-9]){0,1}[0-9])\.){3,3}(?:25[0-5]|(?:2[0-4]|1{0,1}[0-9]){0,1}[0-9])|(?:[0-9a-fA-F]{1,4}:){1,4}:(?:(?:25[0-5]|(?:2[0-4]|1{0,1}[0-9]){0,1}[0-9])\.){3,3}(?:25[0-5]|(?:2[0-4]|1{0,1}[0-9]){0,1}[0-9]))",
        )
        .expect("ipv6 pattern 必须可编译");
        let domain = Regex::new(r"\b(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,}\b")
            .expect("domain pattern 必须可编译");
        (ipv4, ipv6, domain)
    })
}

/// 对应 `hide_sensitive_address`：隐藏字符串中的域名、IPv4 和 IPv6 地址。
pub fn hide_sensitive_address(text: &str) -> String {
    let (ipv4, ipv6, domain) = hide_patterns();
    let text = ipv4.replace_all(text, "***").to_string();
    let text = ipv6.replace_all(&text, "***").to_string();
    domain.replace_all(&text, "***").to_string()
}

/// 对应 `is_valid_path`。
pub fn is_valid_path(path_string: &str) -> bool {
    let path = std::path::Path::new(path_string);
    if path.is_absolute() {
        return true;
    }
    path.components().all(|component| {
        let part = component.as_os_str().to_string_lossy();
        part == "." || part == ".." || is_python_identifier(&part)
    })
}

/// 近似 Python `str.isidentifier()`（XID 语义用 Unicode 字母/数字近似）。
fn is_python_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            if !(first.is_alphabetic() || first == '_') {
                return false;
            }
            chars.all(|c| c.is_alphanumeric() || c == '_')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::field_reassign_with_default
    )]

    use super::*;

    #[test]
    fn getarg_splits_and_filters_empty() {
        assert_eq!(ArgCleaner::getarg(Some("  a  b  "), " "), vec!["a", "b"]);
        assert_eq!(ArgCleaner::getarg(Some("a,,b"), ","), vec!["a", "b"]);
        assert!(ArgCleaner::getarg(None, " ").is_empty());
    }

    #[test]
    fn getall_returns_none_for_empty_instance() {
        assert!(ArgCleaner::getall(None, None).is_none());
        assert_eq!(ArgCleaner::getall(Some(" x "), None), Some(vec!["x".to_string()]));
        assert_eq!(
            ArgCleaner::getall(None, Some("y z")),
            Some(vec!["y".to_string(), "z".to_string()])
        );
    }

    #[test]
    fn remove_mention_keeps_order_and_is_case_insensitive() {
        let out = ArgCleaner::remove_standalone_mention(Some("b @Test a"), Some("@test"));
        assert_eq!(out, Some(vec!["b".to_string(), "a".to_string()]));
        assert!(ArgCleaner::remove_standalone_mention(Some("b a"), Some("test")).is_none());
        assert!(ArgCleaner::remove_standalone_mention(Some("x"), Some("")).is_none());
    }

    #[test]
    fn hide_address_masks_all_kinds() {
        let out = hide_sensitive_address("server 1.2.3.4 and [::1]:80 and www.example.com end");
        assert_eq!(out, "server *** and [***]:80 and *** end");
    }

    #[test]
    fn parse_command_option_full() {
        let option =
            parse_command_option("/test ?s=1,2&thread=8&d=30&realtime=true&sort=h&script=a.js,b.js&include=HK&x=1");
        assert_eq!(option.get("thread"), Some(&json!(8)));
        assert_eq!(option.get("duration"), Some(&json!(30)));
        assert_eq!(option.get("realtime"), Some(&json!(true)));
        assert_eq!(option.get("sort"), Some(&json!("HTTP升序")));
        assert_eq!(option.get("slave"), Some(&json!("1")));
        assert_eq!(option.get("include"), Some(&json!("HK")));
        // Python 侧 "x" 不在 match_option 里，会被丢弃
        assert_eq!(option.get("x"), None);
        let slaves = option.get("slaves").and_then(|v| v.as_array()).unwrap();
        assert_eq!(slaves.len(), 2);
    }

    #[test]
    fn parse_command_option_rejects_bad_values() {
        let option = parse_command_option("/test ?thread=abc&d=0&d=99&realtime=1");
        assert!(option.get("thread").is_none());
        assert!(option.get("duration").is_none());
        assert!(option.get("realtime").is_none());
    }

    #[test]
    fn is_valid_path_semantics() {
        assert!(is_valid_path("C:\\x\\sub.yaml"));
        // Python 侧 "sub.yaml".isidentifier() 为 False（点号不在标识符字符集里）
        assert!(!is_valid_path("sub.yaml"));
        assert!(is_valid_path("sub_yaml"));
        assert!(is_valid_path("."));
        assert!(is_valid_path(".."));
        assert!(!is_valid_path("https://example.com/sub"));
        assert!(!is_valid_path("a\nb: 1"));
        assert!(!is_valid_path("1abc"));
    }

    #[test]
    fn sub_convert_builtin_passthrough() {
        let conf = SubConverterCfg::default();
        // 默认 enable=false
        assert_eq!(sub_convert("http://a/b", &conf), "");
        let mut conf = SubConverterCfg::default();
        conf.enable = true;
        assert_eq!(sub_convert("http://a/b", &conf), "http://a/b");
        assert_eq!(sub_convert("ss://abc", &conf), "ss://abc");
    }
}
