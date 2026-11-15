//! 本地订阅转换总入口，对应 Python 的 `utils/subconvet/converter.py` 与
//! `utils/subconvet/__init__.py` 导出的 `convert` / `parse_subscription`。

use serde_yaml::{Mapping, Value};

use super::parsers::{ParseError, SubscriptionParser};
use super::producers::{produce, produce_clashmeta, produce_json};
use super::util::Proxy;
use crate::subconvet::SubConvertError;

/// 对应 `SubscriptionConverter`。
#[derive(Debug, Clone)]
pub struct SubscriptionConverter {
    pub target: String,
    pub strict: bool,
    pub parser: SubscriptionParser,
}

impl SubscriptionConverter {
    pub fn new(target: &str, strict: bool) -> Self {
        Self {
            target: target.to_string(),
            strict,
            parser: SubscriptionParser::new(strict),
        }
    }

    /// 对应 `parse`。
    pub fn parse(&self, raw: &str) -> Result<Vec<Proxy>, ParseError> {
        self.parser.parse(raw)
    }

    /// 对应 `produce`。
    pub fn produce(&self, proxies: &[Mapping], metadata: Option<&Mapping>) -> Result<String, SubConvertError> {
        produce(proxies, Some(&self.target), metadata)
    }

    /// 对应 `convert`。
    pub fn convert(&self, raw: &str) -> Result<String, SubConvertError> {
        let document = self.parser.parse_document(raw).map_err(SubConvertError::from)?;
        if document.proxies.is_empty() {
            return Err(SubConvertError::Parse(
                "No valid proxy found in subscription content".to_string(),
            ));
        }
        // 对应 `metadata["_comments"] = document.comments`，由 producer 前置回输出。
        let mut metadata = document.metadata.clone();
        if !document.comments.is_empty() {
            metadata.insert(
                Value::String("_comments".to_string()),
                Value::Sequence(document.comments.iter().map(|c| Value::String(c.clone())).collect()),
            );
        }
        self.produce(&document.proxies, Some(&metadata))
    }
}

impl Default for SubscriptionConverter {
    fn default() -> Self {
        Self::new("ClashMeta", false)
    }
}

/// 对应模块级 `parse_subscription`。
pub fn parse_subscription(raw: &str, strict: bool) -> Result<Vec<Proxy>, ParseError> {
    SubscriptionParser::new(strict).parse(raw)
}

/// 对应模块级 `convert`（`__init__.py` 的本地转换总入口）。
pub fn convert(raw: &str, target: &str, strict: bool) -> Result<String, SubConvertError> {
    SubscriptionConverter::new(target, strict).convert(raw)
}

/// 便捷封装：`produce_clashmeta` 直接透传。
pub fn clashmeta_of(proxies: &[Mapping], metadata: Option<&Mapping>) -> String {
    produce_clashmeta(proxies, metadata)
}

/// 便捷封装：`produce_json` 直接透传。
pub fn json_of(proxies: &[Mapping]) -> String {
    produce_json(proxies)
}

/// 对应 `parsers._ensure_text`：bytes → `utf-8-sig` + `errors="replace"`。
pub fn ensure_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}
