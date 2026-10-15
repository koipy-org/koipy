//! Api 常量（对应 Python `bot/api.py`）。
//!
//! Telegram 的 callback_data 硬限制 64 字节；原版在模块导入时对所有常量做长度
//! 检查（`Api.check()`，超长直接抛 ValueError）。Rust 侧以单元测试固化同等的
//! 「导入期断言」：任何常量超过 [`MAX_API_TEXT_LEN`] 都会让测试红掉。

/// 最大 API 文本长度（Telegram callback_data 的 64 字节上限）。
pub const MAX_API_TEXT_LEN: usize = 64;

/// callback API 常量表（字段名与值逐字对照 Python `_Api` 类属性）。
#[derive(Debug)]
pub struct Api;

impl Api {
    pub const GUEST: &str = "/api/g/";
    pub const STOP: &str = "/api/speed/stop";
    pub const SLAVE_PAGE: &str = "/api/s/page/";
    pub const SLAVE_CONTENT: &str = "/api/gsid";
    pub const SLAVE_MULTI_PAGE: &str = "/api/sm/page/";
    pub const SLAVE_MULTI_CONTENT: &str = "/api/sm/gsid";
    pub const SLAVE_MULTI_OK: &str = "/api/sm/ok";
    pub const KEYBOARD_CLOSE: &str = "/api/close";
    pub const SORT: &str = "/api/sort/";
    pub const SCRIPT: &str = "/api/script?show=";
    pub const SCRIPT_PAGE: &str = "/api/script/page/";
    pub const SCRIPT_OK: &str = "/api/script?action=ok";
    pub const SELECT_OK: &str = "/api/ok";
    pub const REVERSE: &str = "/api/button/reverse";
    pub const NYD: &str = "/api/button/nyd";
    pub const CANCEL: &str = "/api/cancel";
    pub const ALIVE: &str = "/api/alive";
    pub const ONLYTOPO: &str = "/api/script?action=topo";
    pub const UDPTYPE: &str = "/api/udptype";
    pub const HIJACK: &str = "/api/hijackdetect";
    pub const ONLYSPEED: &str = "/api/speed";
    pub const ONLYUSPEED: &str = "/api/uspeed";
    pub const OKPAGE: &str = "/api/script?action=okpage";
    pub const ALL: &str = "/api/script?action=fulltest";
    pub const SORT_ORIGIN: &str = "/api/sort/origin";
    pub const SORT_HTTP: &str = "/api/sort/http";
    pub const SORT_RHTTP: &str = "/api/sort/rhttp";
    pub const SORT_ASPEED: &str = "/api/sort/aspeed";
    pub const SORT_ARSPEED: &str = "/api/sort/arspeed";
    pub const SORT_MSPEED: &str = "/api/sort/mspeed";
    pub const SORT_MRSPEED: &str = "/api/sort/mrspeed";
    pub const SORT_RTT: &str = "/api/sort/rtt";
    pub const SORT_RRTT: &str = "/api/sort/rrtt";
    pub const BACK: &str = "/api/back";
    pub const CFG_CT: &str = "/api/config";
    pub const CFG_CT2: &str = "/api/config?c=";
    pub const CFG_DEL: &str = "/api/config/del";
    pub const CFG_NEW: &str = "/api/config/new";
    pub const CFG_EDIT: &str = "/api/config/edit";
    pub const CFG_PRESAVE: &str = "/api/config/presave";
    pub const CFG_PAGE: &str = "/api/config/page/";
    pub const CFG_SAVE: &str = "/api/config/save";
    pub const CFG_RELOAD: &str = "/api/config/reload";
    pub const CFG_RELOAD_PAGE: &str = "/api/config/reloadPage";
    pub const CFG_SAVE_AND_RELOAD: &str = "/api/config/saveAndReload";
    pub const CHANGE_STATUS: &str = "/api/changeStatus";
    pub const CLOSE: &str = "/api/close";
    pub const SPEED_STOP: &str = "/api/speed?action=stop";
    pub const SPEED_REALTIME: &str = "/api/speed?action=realtime";
    pub const SPEED_REALTIME2: &str = "/api/speed?action=normal";
    pub const COMEBACK: &str = "/api/config/comeback";
    pub const DEMO_IMAGE: &str = "/api/demo/image";
    pub const RULE_SETTING: &str = "/api/rule?name=";
    pub const RULE_SETTING_PAGE: &str = "/api/rule?page=";
    pub const RULE_NEW: &str = "/api/rule/new";
    pub const LANG_SELECT: &str = "/api/lang?code=";
    pub const LICENSE_ABOUT: &str = "/api/license/about";
}

/// 全量常量的长度检查（对应 Python `Api.check()` 的导入期断言）。
pub fn check() -> Result<(), String> {
    const ALL: &[(&str, &str)] = &[
        ("guest", Api::GUEST),
        ("stop", Api::STOP),
        ("slave_page", Api::SLAVE_PAGE),
        ("slave_content", Api::SLAVE_CONTENT),
        ("slave_multi_page", Api::SLAVE_MULTI_PAGE),
        ("slave_multi_content", Api::SLAVE_MULTI_CONTENT),
        ("slave_multi_ok", Api::SLAVE_MULTI_OK),
        ("keyboard_close", Api::KEYBOARD_CLOSE),
        ("sort", Api::SORT),
        ("script", Api::SCRIPT),
        ("script_page", Api::SCRIPT_PAGE),
        ("script_ok", Api::SCRIPT_OK),
        ("select_ok", Api::SELECT_OK),
        ("reverse", Api::REVERSE),
        ("nyd", Api::NYD),
        ("cancel", Api::CANCEL),
        ("alive", Api::ALIVE),
        ("onlytopo", Api::ONLYTOPO),
        ("udptype", Api::UDPTYPE),
        ("hijack", Api::HIJACK),
        ("onlyspeed", Api::ONLYSPEED),
        ("onlyuspeed", Api::ONLYUSPEED),
        ("okpage", Api::OKPAGE),
        ("all", Api::ALL),
        ("sort_origin", Api::SORT_ORIGIN),
        ("sort_http", Api::SORT_HTTP),
        ("sort_rhttp", Api::SORT_RHTTP),
        ("sort_aspeed", Api::SORT_ASPEED),
        ("sort_arspeed", Api::SORT_ARSPEED),
        ("sort_mspeed", Api::SORT_MSPEED),
        ("sort_mrspeed", Api::SORT_MRSPEED),
        ("sort_rtt", Api::SORT_RTT),
        ("sort_rrtt", Api::SORT_RRTT),
        ("back", Api::BACK),
        ("cfg_ct", Api::CFG_CT),
        ("cfg_ct2", Api::CFG_CT2),
        ("cfg_del", Api::CFG_DEL),
        ("cfg_new", Api::CFG_NEW),
        ("cfg_edit", Api::CFG_EDIT),
        ("cfg_presave", Api::CFG_PRESAVE),
        ("cfg_page", Api::CFG_PAGE),
        ("cfg_save", Api::CFG_SAVE),
        ("cfg_reload", Api::CFG_RELOAD),
        ("cfg_reload_page", Api::CFG_RELOAD_PAGE),
        ("cfg_save_and_reload", Api::CFG_SAVE_AND_RELOAD),
        ("change_status", Api::CHANGE_STATUS),
        ("close", Api::CLOSE),
        ("speed_stop", Api::SPEED_STOP),
        ("speed_realtime", Api::SPEED_REALTIME),
        ("speed_realtime2", Api::SPEED_REALTIME2),
        ("comeback", Api::COMEBACK),
        ("demo_image", Api::DEMO_IMAGE),
        ("rule_setting", Api::RULE_SETTING),
        ("rule_setting_page", Api::RULE_SETTING_PAGE),
        ("rule_new", Api::RULE_NEW),
        ("lang_select", Api::LANG_SELECT),
        ("license_about", Api::LICENSE_ABOUT),
    ];
    for (name, value) in ALL {
        if value.len() > MAX_API_TEXT_LEN {
            return Err(format!(
                "the attribute '{name}' is too long, can not bigger than {MAX_API_TEXT_LEN}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn all_api_constants_within_64_bytes() {
        check().unwrap_or_else(|e| panic!("Api.check 失败: {e}"));
    }

    /// 常量值抽查：与 Python `_Api` 逐字一致。
    #[test]
    fn spot_check_values() {
        assert_eq!(Api::SCRIPT, "/api/script?show=");
        assert_eq!(Api::CFG_SAVE_AND_RELOAD, "/api/config/saveAndReload");
        assert_eq!(Api::LANG_SELECT, "/api/lang?code=");
        assert_eq!(Api::GUEST, "/api/g/");
        assert_eq!(Api::RULE_SETTING_PAGE, "/api/rule?page=");
    }
}
