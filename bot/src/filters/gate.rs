//! Applies license restrictions to command dispatch.

use koipy_core::config::KoiConfig;

use crate::command::MessageContext;

/// license 校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    /// Rejects the command with a user-facing explanation.
    Deny(String),
}

pub trait LicenseGate: Send + Sync {
    fn check(&self, ctx: &MessageContext, config: &KoiConfig) -> GateVerdict;
}

/// Allows requests without imposing license restrictions.
#[derive(Debug, Default)]
pub struct PermissiveGate {
    warned: std::sync::atomic::AtomicBool,
}

impl PermissiveGate {
    pub fn new() -> Self {
        Self::default()
    }
}

impl LicenseGate for PermissiveGate {
    fn check(&self, _ctx: &MessageContext, _config: &KoiConfig) -> GateVerdict {
        use std::sync::atomic::Ordering;
        if !self.warned.swap(true, Ordering::Relaxed) {
            tracing::warn!("license 校验未接入（SEC-02 暂缓），license_filter 一律放行");
        }
        GateVerdict::Allow
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn ctx() -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: "/test".to_string(),
            chat_kind: crate::command::ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    #[test]
    fn permissive_gate_always_allows() {
        let gate = PermissiveGate::new();
        let config = KoiConfig::default();
        for _ in 0..3 {
            assert_eq!(gate.check(&ctx(), &config), GateVerdict::Allow);
        }
    }
}
