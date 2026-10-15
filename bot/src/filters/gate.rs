//! license gate（原版 `filters.py::license_filter`）。
//!
//! ⚠️ **SEC-02 按项目负责人决定暂不移植**（他可能会改许可证实现）。
//! 这里把 gate 做成可插拔的判定位：[`LicenseGate`] trait。
//! 当前实现 [`PermissiveGate`] 是「总是放行 + 首次调用时 warn 提示」，
//! **不伪造任何校验逻辑**。等 SEC-02 落地后，换成真正实现该 trait 的类型即可，
//! `decide()` 里的接线位置（license 先于权限，对齐原版
//! `command(...) & license_filter(...) & (group_filter(...) | KoipyFilter.user())`）不变。

use koipy_core::config::KoiConfig;

use crate::command::MessageContext;

/// license 校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    /// 拒绝并携带要回复给用户的文案（原版 `lang.license_limit1`）。
    Deny(String),
}

pub trait LicenseGate: Send + Sync {
    fn check(&self, ctx: &MessageContext, config: &KoiConfig) -> GateVerdict;
}

/// 占位实现：总是放行，首次调用时提示 license 校验未接入。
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
