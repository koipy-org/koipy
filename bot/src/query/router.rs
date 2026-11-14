//! callback 数据 → 处理动作的路由决策（对应原版各 callback handler 的
//! `if query.data == Api.xxx` 分发链）。
//!
//! 这里只做**纯决策**：把 callback 数据解析成 [`CallbackRoute`]，
//! 再由 telegram 层执行。legacy 兼容的判定顺序与原版一致：
//! 精确匹配的 Api 常量优先，其次前缀路由（分页/内容/代码参数）。

use super::api::Api;
use super::callback_uri::{parse_callback, strip_scheme};

/// 从 callback 数据识别出的路由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackRoute {
    /// 关闭键盘：删除消息并清缓存（`/api/close`）。
    KeyboardClose,
    /// 取消：编辑为取消文案（`/api/cancel`）。
    Cancel,
    /// 脚本勾选切换（`/api/script<名字>` 传统拼接）。
    ScriptToggle { name: String },
    /// 脚本翻页（`koipy:/api/script/page/<n>`）。
    ScriptPage { page: i64 },
    /// 脚本确认（`/api/script?action=ok`）。
    ScriptOk,
    /// 「本页提交」锁定当前页（`/api/script?action=okpage`）。
    ScriptOkPage,
    /// 反转勾选（`/api/button/reverse`）。
    Reverse,
    /// 全选（`/api/script?action=fulltest`）。
    TestAll,
    /// 单测速（`/api/speed`）。
    OnlySpeed,
    /// 单上传测速（`/api/uspeed`）。
    OnlyUSpeed,
    /// 单拓扑（`/api/script?action=topo`）。
    OnlyTopo,
    /// UDP 类型检测（`/api/udptype`）。
    UdpType,
    /// 劫持检测（`/api/hijackdetect`）。
    Hijack,
    /// 存活检测（`/api/alive`）。
    Alive,
    /// 排序选择（`/api/sort/<key>`）。
    Sort { key: String },
    /// 单后端选择（`koipy:/api/gsid?c=<id>`）。
    SlaveSelect { slave_id: String },
    /// 单后端翻页（`koipy:/api/s/page/<n>`）。
    SlavePage { page: i64 },
    /// 多选后端（`koipy:/api/sm/gsid?c=<id>`）。
    SlaveMultiToggle { slave_id: String },
    /// 多选翻页（`koipy:/api/sm/page/<n>`）。
    SlaveMultiPage { page: i64 },
    /// 多选确认（`/api/sm/ok`）。
    SlaveMultiOk,
    /// 选择确认（`/api/ok`）。
    SelectOk,
    /// 规则列表翻页（`/api/rule?page=<n>`）。
    RuleSettingPage { page: i64 },
    /// 规则项查看 / 编辑 / 删除（`/api/rule?name=<name>&action=<action>`）。
    RuleSetting {
        action: Option<String>,
        name: Option<String>,
    },
    /// 新建规则（`/api/rule/new`）。
    RuleNew,
    /// 配置浏览翻页（`koipy:/api/config/page/<n>`）。
    CfgPage { page: i64 },
    /// 配置浏览进入子项（`koipy:/api/config?c=<index>`）。
    CfgContent { index: usize },
    /// 配置返回上一级（`/api/config/comeback`）。
    CfgComeback,
    /// 「仅重载」确认（`/api/config/reload`，不落盘）。
    CfgReload,
    /// 「保存并重载」确认（`/api/config/saveAndReload`）。
    CfgSaveAndReload,
    /// 打开重载确认页（`/api/config/reloadPage`，/set 落盘确认入口）。
    CfgReloadPage,
    /// 删除配置项（`/api/config/del`）。
    CfgDel,
    /// 编辑配置项（`/api/config/edit`）。
    CfgEdit,
    /// 语言选择（`koipy:/api/lang?code=<code>`）。
    LangSelect { code: String },
    /// 许可证说明（`/api/license/about`）。
    LicenseAbout,
    /// `/demo` 的示例图（`/api/demo/image`）。
    DemoImage,
    /// 停止任务（`/api/speed?action=stop`）。
    SpeedStop,
    /// 实时进度开关（`/api/speed?action=realtime|normal`）。
    SpeedRealtimeToggle,
    /// guest 内联流程路由。
    Guest(GuestRoute),
    /// 未知路由。
    Unknown { data: String },
}

/// guest 内联流程（`/api/g/...`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestRoute {
    /// 后端按下标切换（`/api/g/s:<index>`）。
    SlaveToggle { index: usize },
    /// 后端翻页（`/api/g/p/<n>` 或 `/api/g/p:<n>`）。
    SlavePage { page: i64 },
    /// 排序选择（`/api/g/o:<key>`）。
    Sort { key: String },
    /// 脚本按下标切换（`/api/g/i:<index>`）。
    ScriptToggle { index: usize },
    /// 脚本翻页（`/api/g/p:<n>`）。
    ScriptPage { page: i64 },
    /// 脚本 quick 动作（`/api/g/q:<name>`）。
    Quick { name: String },
    /// 取消（`/api/g/x`）。
    Cancel,
    /// 确认（`/api/g/ok`）。
    Ok,
}

/// 解析 callback 数据为路由。`strip_scheme` 后做前缀/精确匹配，
/// 匹配顺序对齐原版各 handler 的 if/elif 链。
pub fn route(data: &[u8]) -> CallbackRoute {
    let raw = String::from_utf8_lossy(data);
    route_str(&raw)
}

pub fn route_str(raw: &str) -> CallbackRoute {
    let data = strip_scheme(raw);

    // ---- 精确匹配（顺序对齐原版）----
    match data {
        Api::KEYBOARD_CLOSE => return CallbackRoute::KeyboardClose,
        Api::CANCEL => return CallbackRoute::Cancel,
        Api::SCRIPT_OK => return CallbackRoute::ScriptOk,
        Api::OKPAGE => return CallbackRoute::ScriptOkPage,
        Api::REVERSE => return CallbackRoute::Reverse,
        Api::ALL => return CallbackRoute::TestAll,
        Api::ONLYSPEED => return CallbackRoute::OnlySpeed,
        Api::ONLYUSPEED => return CallbackRoute::OnlyUSpeed,
        Api::ONLYTOPO => return CallbackRoute::OnlyTopo,
        Api::UDPTYPE => return CallbackRoute::UdpType,
        Api::HIJACK => return CallbackRoute::Hijack,
        Api::ALIVE => return CallbackRoute::Alive,
        Api::SELECT_OK => return CallbackRoute::SelectOk,
        Api::RULE_NEW => return CallbackRoute::RuleNew,
        Api::SLAVE_MULTI_OK => return CallbackRoute::SlaveMultiOk,
        Api::CFG_RELOAD => return CallbackRoute::CfgReload,
        Api::CFG_SAVE_AND_RELOAD => return CallbackRoute::CfgSaveAndReload,
        Api::CFG_RELOAD_PAGE => return CallbackRoute::CfgReloadPage,
        Api::CFG_DEL => return CallbackRoute::CfgDel,
        Api::CFG_EDIT => return CallbackRoute::CfgEdit,
        Api::COMEBACK => return CallbackRoute::CfgComeback,
        Api::LICENSE_ABOUT => return CallbackRoute::LicenseAbout,
        Api::DEMO_IMAGE => return CallbackRoute::DemoImage,
        Api::SPEED_STOP => return CallbackRoute::SpeedStop,
        Api::SPEED_REALTIME | Api::SPEED_REALTIME2 => return CallbackRoute::SpeedRealtimeToggle,
        _ => {}
    }

    // ---- guest 前缀 ----
    if let Some(rest) = data.strip_prefix(Api::GUEST) {
        let route = parse_guest_action(rest);
        return CallbackRoute::Guest(route);
    }

    // ---- 前缀路由 ----
    if let Some(page) = data.strip_prefix(Api::SCRIPT_PAGE) {
        return CallbackRoute::ScriptPage {
            page: page.parse().unwrap_or(1),
        };
    }
    if let Some(name) = data.strip_prefix(Api::SCRIPT) {
        return CallbackRoute::ScriptToggle { name: name.to_string() };
    }
    if let Some(key) = data.strip_prefix(Api::SORT) {
        return CallbackRoute::Sort { key: key.to_string() };
    }
    if let Some(page) = data.strip_prefix(Api::SLAVE_PAGE) {
        return CallbackRoute::SlavePage {
            page: page.parse().unwrap_or(1),
        };
    }
    if let Some(page) = data.strip_prefix(Api::SLAVE_MULTI_PAGE) {
        return CallbackRoute::SlaveMultiPage {
            page: page.parse().unwrap_or(1),
        };
    }
    if let Some(page) = data.strip_prefix(Api::CFG_PAGE) {
        return CallbackRoute::CfgPage {
            page: page.parse().unwrap_or(1),
        };
    }
    if let Some(code) = data.strip_prefix(Api::LANG_SELECT) {
        return CallbackRoute::LangSelect { code: code.to_string() };
    }
    // 规则设置：分页前缀必须先于内容前缀判断。
    if let Some(page) = data.strip_prefix(Api::RULE_SETTING_PAGE) {
        return CallbackRoute::RuleSettingPage {
            page: page.parse().unwrap_or(1),
        };
    }
    if data.starts_with(Api::RULE_SETTING) {
        let parsed = parse_callback(data);
        let name = parsed
            .params
            .get("name")
            .or_else(|| parsed.params.get("value"))
            .or_else(|| parsed.params.get("raw"))
            .cloned();
        let action = parsed.params.get("action").cloned();
        return CallbackRoute::RuleSetting { action, name };
    }

    // ---- koipy: URI 的 query 形式（gsid / config?c= 等）----
    let parsed = parse_callback(data);
    if let Some(path) = parsed.path {
        match path.as_str() {
            Api::SLAVE_CONTENT => {
                if let Some(id) = parsed.params.get("c") {
                    return CallbackRoute::SlaveSelect { slave_id: id.clone() };
                }
            }
            Api::SLAVE_MULTI_CONTENT => {
                if let Some(id) = parsed.params.get("c") {
                    return CallbackRoute::SlaveMultiToggle { slave_id: id.clone() };
                }
            }
            Api::CFG_CT => {
                if let Some(index) = parsed.params.get("c") {
                    return CallbackRoute::CfgContent {
                        index: index.parse().unwrap_or(0),
                    };
                }
            }
            _ => {}
        }
    }

    CallbackRoute::Unknown { data: data.to_string() }
}

/// guest 动作解析（原版 `GuestInlineSelector.handle` 的 action 分支）。
fn parse_guest_action(action: &str) -> GuestRoute {
    if action == "x" {
        return GuestRoute::Cancel;
    }
    if action == "ok" {
        return GuestRoute::Ok;
    }
    if let Some(rest) = action.strip_prefix("s:") {
        return GuestRoute::SlaveToggle {
            index: rest.parse().unwrap_or(usize::MAX),
        };
    }
    if let Some(rest) = action.strip_prefix("p/") {
        return GuestRoute::SlavePage {
            page: rest.parse().unwrap_or(1),
        };
    }
    if let Some(rest) = action.strip_prefix("p:") {
        return GuestRoute::ScriptPage {
            page: rest.parse().unwrap_or(1),
        };
    }
    if let Some(rest) = action.strip_prefix("i:") {
        return GuestRoute::ScriptToggle {
            index: rest.parse().unwrap_or(usize::MAX),
        };
    }
    if let Some(rest) = action.strip_prefix("o:") {
        return GuestRoute::Sort { key: rest.to_string() };
    }
    if let Some(rest) = action.strip_prefix("q:") {
        return GuestRoute::Quick { name: rest.to_string() };
    }
    GuestRoute::Ok
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn exact_routes() {
        assert_eq!(route_str("/api/close"), CallbackRoute::KeyboardClose);
        assert_eq!(route_str("/api/cancel"), CallbackRoute::Cancel);
        assert_eq!(route_str("/api/script?action=ok"), CallbackRoute::ScriptOk);
        assert_eq!(route_str("/api/config/reloadPage"), CallbackRoute::CfgReloadPage);
        assert_eq!(route_str("/api/config/saveAndReload"), CallbackRoute::CfgSaveAndReload);
        assert_eq!(route_str("/api/speed?action=stop"), CallbackRoute::SpeedStop);
        assert_eq!(
            route_str("koipy:/api/speed?action=realtime"),
            CallbackRoute::SpeedRealtimeToggle
        );
        assert_eq!(
            route_str("/api/lang?code=zh_CN"),
            CallbackRoute::LangSelect {
                code: "zh_CN".to_string()
            }
        );
    }

    #[test]
    fn rule_setting_routes() {
        assert_eq!(route_str("/api/rule/new"), CallbackRoute::RuleNew);
        assert_eq!(
            route_str("koipy:/api/rule?page=3"),
            CallbackRoute::RuleSettingPage { page: 3 }
        );
        assert_eq!(
            route_str("/api/rule?name=foo"),
            CallbackRoute::RuleSetting {
                action: None,
                name: Some("foo".to_string()),
            }
        );
        assert_eq!(
            route_str("koipy:/api/rule?name=foo&action=del"),
            CallbackRoute::RuleSetting {
                action: Some("del".to_string()),
                name: Some("foo".to_string()),
            }
        );
    }

    #[test]
    fn legacy_script_toggle() {
        // 传统拼接：Api.script（"/api/script?show="）+ 名字（split 为空）
        assert_eq!(
            route_str("/api/script?show=✅ ping"),
            CallbackRoute::ScriptToggle {
                name: "✅ ping".to_string()
            }
        );
    }

    #[test]
    fn guest_routes() {
        assert_eq!(
            route_str("/api/g/i:5"),
            CallbackRoute::Guest(GuestRoute::ScriptToggle { index: 5 })
        );
        assert_eq!(
            route_str("koipy:/api/g/p:3"),
            CallbackRoute::Guest(GuestRoute::ScriptPage { page: 3 })
        );
        assert_eq!(
            route_str("koipy:/api/g/o:as"),
            CallbackRoute::Guest(GuestRoute::Sort { key: "as".to_string() })
        );
        assert_eq!(route_str("/api/g/x"), CallbackRoute::Guest(GuestRoute::Cancel));
        assert_eq!(route_str("/api/g/ok"), CallbackRoute::Guest(GuestRoute::Ok));
        assert_eq!(
            route_str("koipy:/api/g/p/2"),
            CallbackRoute::Guest(GuestRoute::SlavePage { page: 2 })
        );
    }

    #[test]
    fn query_form_routes() {
        assert_eq!(
            route_str("koipy:/api/gsid?c=42"),
            CallbackRoute::SlaveSelect {
                slave_id: "42".to_string()
            }
        );
        assert_eq!(
            route_str("koipy:/api/config?c=7"),
            CallbackRoute::CfgContent { index: 7 }
        );
    }

    #[test]
    fn unknown_falls_back() {
        assert!(matches!(route_str("nonsense"), CallbackRoute::Unknown { .. }));
    }
}
