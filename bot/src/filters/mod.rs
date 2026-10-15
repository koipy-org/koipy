//! 消息过滤器链（TG-02），对应 Python `bot/myfilters/filters.py` + `bot/check.py` 的纯函数部分。
//!
//! 判定顺序（对应原版 loader 的 handler group 优先级）：
//! 1. flood 限流（原版 System 组，对所有消息生效，仅私聊/来宾）
//! 2. 指令解析与寻址（原版 `command()` 过滤器）
//! 3. bypassMode（原版 `command()` 内：bypass 开启时仅自定义指令生效）
//! 4. private_only / 权限（原版 `KoipyFilter.admin/user`）
//! 5. license gate（原版 `license_filter`，SEC-02 暂缓，默认放行）
//!
//! 回调类过滤器（`prefix_filter` / `call_data_filter` / `message` / `callback_master`
//! 的接线）属于 TG-04，本切片只移植可独立成立的纯判定函数。

pub mod actor;
pub mod flood;
pub mod gate;
pub mod message;

pub use actor::{is_actor_in, is_admin_actor, is_member_actor, is_user_actor, split_actor_config};
pub use flood::FloodLimiter;
pub use gate::{GateVerdict, LicenseGate, PermissiveGate};
pub use message::{LengthFilter, anti_group_should_leave, callback_master_allows, group_filter_allows, is_self};

use koipy_core::localization::LanguagePack;

/// 原版 `lang.is_not_admin` 的 dataclass 默认值（两份语言 yml 里都没有这个键，
/// 实际运行时永远落到 Python `Translation` 的字段默认值，这里如实复刻）。
pub const IS_NOT_ADMIN_FALLBACK: &str = "❌您不是bot的管理员，无法操作~";
/// 原版 `lang.is_not_user` 的 dataclass 默认值。
pub const IS_NOT_USER_FALLBACK: &str = "❌您没有用户权限，无法使用~";
/// 原版 `lang.license_limit1` 的 dataclass 默认值。
pub const LICENSE_LIMIT1_FALLBACK: &str = "❌ 您的激活码不适用于公开测试，考虑赞助开发者以解锁此功能。";

/// 取鉴权失败提示文案：语言包优先，缺失时回落到原版默认值。
pub fn deny_text(pack: &LanguagePack, key: &str, fallback: &str) -> String {
    pack.get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}
