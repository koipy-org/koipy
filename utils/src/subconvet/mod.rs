//! Parses proxy subscriptions and exports normalized nodes.

pub mod converter;
pub mod parsers;
pub mod producers;
pub mod util;
pub mod yaml_dump;

pub use converter::{SubscriptionConverter, convert, parse_subscription};
pub use parsers::{
    ParseError, SUPPORTED_PROXY_TYPES, SubscriptionDocument, SubscriptionParser, parse_line, parse_structured,
    parse_subscription as parse_subscription_parsers,
};
pub use producers::{
    normalize_target, produce, produce_clashmeta, produce_json, producer_normalize_proxy, value_to_json,
};
pub use util::{Proxy, normalize_proxy};

/// Failure during subscription parsing or conversion.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubConvertError {
    /// `ParseError`：订阅内容里解析不出任何有效节点。
    #[error("{0}")]
    Parse(String),
    /// Indicates an unsupported output format.
    #[error("Unsupported target platform: {0}")]
    UnsupportedTarget(String),
    /// 解析层的错误透传。
    #[error(transparent)]
    Parser(#[from] ParseError),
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
    fn convert_end_to_end_for_uri_list() {
        let raw = "ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ@1.2.3.4:8388#node1\ntrojan://pwd@example.com:443#node2\n";
        let out = convert(raw, "ClashMeta", false).unwrap();
        assert!(out.starts_with("proxies:\n"), "{out}");
        assert!(out.contains("name: node1"), "{out}");
        assert!(out.contains("type: trojan"), "{out}");
    }

    #[test]
    fn convert_empty_subscription_raises_parse_error() {
        let err = convert("http://not-a-proxy\n", "ClashMeta", false).unwrap_err();
        assert_eq!(err.to_string(), "No valid proxy found in subscription content");
    }

    #[test]
    fn convert_json_target_and_unsupported_target() {
        let raw = "trojan://pwd@example.com:443#node2\n";
        let out = convert(raw, "json", false).unwrap();
        assert!(out.starts_with("[\n  {"), "{out}");
        let err = convert(raw, "surge", false).unwrap_err();
        assert_eq!(err.to_string(), "Unsupported target platform: surge");
    }
}
