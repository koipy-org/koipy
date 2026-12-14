//! Checks message eligibility and formats access denials.

pub mod actor;
pub mod flood;
pub mod gate;
pub mod message;

pub use actor::{is_actor_in, is_admin_actor, is_member_actor, is_user_actor, split_actor_config};
pub use flood::FloodLimiter;
pub use gate::{GateVerdict, LicenseGate, PermissiveGate};
pub use message::{LengthFilter, anti_group_should_leave, callback_master_allows, group_filter_allows, is_self};

use koipy_core::localization::LanguagePack;

/// Default message for commands requiring administrator access.
pub const IS_NOT_ADMIN_FALLBACK: &str = "❌您不是bot的管理员，无法操作~";
/// Default message for commands requiring an authorized user.
pub const IS_NOT_USER_FALLBACK: &str = "❌您没有用户权限，无法使用~";
/// Default message for a license restriction.
pub const LICENSE_LIMIT1_FALLBACK: &str = "❌ 您的激活码不适用于公开测试，考虑赞助开发者以解锁此功能。";

/// Looks up a localized explanation for a denied command.
pub fn deny_text(pack: &LanguagePack, key: &str, fallback: &str) -> String {
    pack.get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}
