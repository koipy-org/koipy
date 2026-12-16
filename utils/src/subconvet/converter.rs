//! Converts subscription content between supported formats.

use serde_yaml::{Mapping, Value};

use super::parsers::{ParseError, SubscriptionParser};
use super::producers::{produce, produce_clashmeta, produce_json, produce_owned};
use super::util::Proxy;
use crate::subconvet::SubConvertError;

/// Parses and exports subscriptions in the selected format.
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

    /// Parses the supplied subscription content.
    pub fn parse(&self, raw: &str) -> Result<Vec<Proxy>, ParseError> {
        self.parser.parse(raw)
    }

    /// Serializes a parsed subscription in the target format.
    pub fn produce(&self, proxies: &[Mapping], metadata: Option<&Mapping>) -> Result<String, SubConvertError> {
        produce(proxies, Some(&self.target), metadata)
    }

    /// Parses a subscription and renders it in the requested format.
    pub fn convert(&self, raw: &str) -> Result<String, SubConvertError> {
        let document = self.parser.parse_document(raw).map_err(SubConvertError::from)?;
        if document.proxies.is_empty() {
            return Err(SubConvertError::Parse(
                "No valid proxy found in subscription content".to_string(),
            ));
        }
        let mut metadata = document.metadata;
        if !document.comments.is_empty() {
            metadata.insert(
                Value::String("_comments".to_string()),
                Value::Sequence(document.comments.into_iter().map(Value::String).collect()),
            );
        }
        produce_owned(document.proxies.into_iter(), Some(&self.target), metadata)
    }
}

impl Default for SubscriptionConverter {
    fn default() -> Self {
        Self::new("ClashMeta", false)
    }
}

/// Extracts proxies from the supplied subscription.
pub fn parse_subscription(raw: &str, strict: bool) -> Result<Vec<Proxy>, ParseError> {
    SubscriptionParser::new(strict).parse(raw)
}

/// Converts subscription content to the selected target.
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

/// Converts the supplied content to text.
pub fn ensure_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}
