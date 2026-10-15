#![allow(non_snake_case)]
//! 对应 Python `utils/types/items.py`：测试项（matrix item）目录。
//!
//! 原版用 20+ 个 dataclass 子类表达「按名字分派的测试项」，Rust 侧收敛为
//! [`ItemType`]（name + script）加三个构造函数，语义等价：
//! - `ITEM_TYPE_REGISTRY[name] -> cls` 对应 [`ItemType::from_name`]；
//! - `ScriptItem.from_script` 对应 [`ItemType::from_script`]（含 GEOIP 内置
//!   脚本强制替换、未知 gofunc 名回落 `TEST_SCRIPT` 的非显而易见行为）。

use crate::config::model::{DEFAULT_GEOIP_PATH, Script, ScriptCfg};

/// 对应 `resolve_geoip_script()`：gofunc 的 GEOIP 项强制使用内置脚本内容。
pub fn default_geo_script() -> String {
    crate::resolve::resolve_geoip_script(DEFAULT_GEOIP_PATH)
}

pub const USPEED_ITEMS: &[&str] = &["USPEED_AVERAGE", "USPEED_MAX", "USPEED_PER_SECOND"];
pub const SPEED_ITEMS: &[&str] = &[
    "SPEED_AVERAGE",
    "SPEED_MAX",
    "SPEED_PER_SECOND",
    "USPEED_AVERAGE",
    "USPEED_MAX",
    "USPEED_PER_SECOND",
];
pub const GEO_ITEMS: &[&str] = &["GEOIP_INBOUND", "GEOIP_OUTBOUND"];
pub const PING_ITEMS: &[&str] = &[
    "TEST_PING_CONN",
    "TEST_PING_RTT",
    "TEST_PING_MAX_RTT",
    "TEST_PING_SD_RTT",
    "TEST_PING_SD_CONN",
    "TEST_PING_TOTAL_RTT",
    "TEST_PING_TOTAL_CONN",
    "TEST_PING_PACKET_LOSS",
    "TEST_HTTP_CODE",
    "UDP_TYPE",
    "TEST_HIJACK_DETECTION",
    "TEST_PING_MAX_CONN",
];
/// 对应 `BUILTIN_ITEMS = SPEED_ITEMS | PING_ITEMS`。
pub const BUILTIN_ITEMS: &[&str] = &[
    "SPEED_AVERAGE",
    "SPEED_MAX",
    "SPEED_PER_SECOND",
    "USPEED_AVERAGE",
    "USPEED_MAX",
    "USPEED_PER_SECOND",
    "TEST_PING_CONN",
    "TEST_PING_RTT",
    "TEST_PING_MAX_RTT",
    "TEST_PING_SD_RTT",
    "TEST_PING_SD_CONN",
    "TEST_PING_TOTAL_RTT",
    "TEST_PING_TOTAL_CONN",
    "TEST_PING_PACKET_LOSS",
    "TEST_HTTP_CODE",
    "UDP_TYPE",
    "TEST_HIJACK_DETECTION",
    "TEST_PING_MAX_CONN",
];

pub fn is_uspeed_item(name: &str) -> bool {
    USPEED_ITEMS.contains(&name)
}

pub fn is_speed_item(name: &str) -> bool {
    SPEED_ITEMS.contains(&name)
}

pub fn is_geo_item(name: &str) -> bool {
    GEO_ITEMS.contains(&name)
}

pub fn is_ping_item(name: &str) -> bool {
    PING_ITEMS.contains(&name)
}

pub fn is_builtin_item(name: &str) -> bool {
    BUILTIN_ITEMS.contains(&name)
}

/// 对应 `ITEM_TYPE_REGISTRY`：name → 该类内置项的默认 `Script(type=gofunc, rank=…)`。
/// GEOIP 项刻意不在注册表里（同一个名字既可能是内置也可能是 JS 实现）。
pub fn builtin_script_for(name: &str) -> Option<Script> {
    let (name, rank) = match name {
        "SPEED_AVERAGE" => ("SPEED_AVERAGE", -97),
        "SPEED_MAX" => ("SPEED_MAX", -96),
        "SPEED_PER_SECOND" => ("SPEED_PER_SECOND", -95),
        "USPEED_AVERAGE" => ("USPEED_AVERAGE", -94),
        "USPEED_MAX" => ("USPEED_MAX", -93),
        "USPEED_PER_SECOND" => ("USPEED_PER_SECOND", -92),
        "TEST_PING_CONN" => ("TEST_PING_CONN", -99),
        "TEST_PING_RTT" => ("TEST_PING_RTT", -100),
        "TEST_PING_MAX_RTT" => ("TEST_PING_MAX_RTT", -100),
        "TEST_PING_MAX_CONN" => ("TEST_PING_MAX_CONN", -100),
        "TEST_PING_SD_RTT" => ("TEST_PING_SD_RTT", -98),
        "TEST_PING_SD_CONN" => ("TEST_PING_SD_CONN", -98),
        "TEST_PING_TOTAL_RTT" => ("TEST_PING_TOTAL_RTT", -100),
        "TEST_PING_TOTAL_CONN" => ("TEST_PING_TOTAL_CONN", -100),
        "TEST_HTTP_CODE" => ("TEST_HTTP_CODE", -100),
        "TEST_PING_PACKET_LOSS" => ("TEST_PING_PACKET_LOSS", 0),
        "UDP_TYPE" => ("UDP_TYPE", 100),
        "TEST_HIJACK_DETECTION" => ("TEST_HIJACK_DETECTION", 1),
        _ => return None,
    };
    Some(Script {
        r#type: crate::config::model::SCRIPT_TYPE_GOFUNC.to_string(),
        name: name.to_string(),
        rank,
        content: String::new(),
    })
}

/// 对应 `BaseItem` 及其全部子类。`name == "TEST_SCRIPT"` 的项带用户脚本。
#[derive(Debug, Clone, PartialEq)]
pub struct ItemType {
    pub name: String,
    pub script: Option<Script>,
}

impl Default for ItemType {
    fn default() -> Self {
        Self {
            name: "BASE".to_string(),
            script: None,
        }
    }
}

impl ItemType {
    pub fn base() -> Self {
        Self::default()
    }

    /// 对应 `ScriptItem`：`name = "TEST_SCRIPT"`，脚本由调用方填充。
    pub fn script_item() -> Self {
        Self {
            name: "TEST_SCRIPT".to_string(),
            script: None,
        }
    }

    /// 对应 `ITEM_TYPE_REGISTRY`：按名字还原内置项；未知名字回落 `BaseItem`。
    pub fn from_name(name: &str) -> Self {
        Self {
            name: name.to_string(),
            script: builtin_script_for(name),
        }
    }

    /// 对应 `ScriptItem.from_script`：深拷贝脚本并按类型分派。
    ///
    /// 非显而易见行为（原版如此）：
    /// - gofunc 且名字能匹配内置表 → 产出与脚本同名的内置项；
    /// - gofunc 的 GEOIP 项强制把 content 换成内置 geoip 脚本；
    /// - gofunc 名字不匹配 → 打日志且 **name 保持 `TEST_SCRIPT`**（回落后
    ///   仍会被 `build_request_matrix` 当作 TEST_SCRIPT 项发出去）；
    /// - gojajs → 脚本内容按「路径 or 内容」解析；
    /// - 其余类型打日志；
    /// - 结尾 GEOIP 名字会把 `name` 改写为脚本名。
    pub fn from_script(script: &Script) -> Self {
        let mut item = Self::script_item();
        let mut copyscript = script.clone();
        match copyscript.r#type.as_str() {
            crate::config::model::SCRIPT_TYPE_GOFUNC => {
                let builtin = builtin_script_for(&copyscript.name);
                let matched = if copyscript.name == "GEOIP_INBOUND" || copyscript.name == "GEOIP_OUTBOUND" {
                    // gofunc 的 GEOIP 是内置实现，强制使用内置 geoip 脚本。
                    copyscript.content = default_geo_script();
                    true
                } else {
                    builtin.is_some()
                };
                if matched {
                    item.name = copyscript.name.clone();
                } else {
                    tracing::warn!("Can not match the script item:  {}", copyscript.name);
                }
            }
            crate::config::model::SCRIPT_TYPE_GOJAJS => {
                copyscript.content = resolve_path_or_content(&copyscript.content);
            }
            other => {
                tracing::warn!("Can not match the script type:  {other}");
            }
        }
        item.script = Some(copyscript);
        if is_geo_item(item.script.as_ref().map(|s| s.name.as_str()).unwrap_or("")) {
            item.name = item.script.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        }
        item
    }

    /// 对应 `ScriptItem.from_str`：按名字在 scriptConfig 里找脚本再走 `from_script`。
    pub fn from_str(itemstr: &str, koicfg: &crate::config::KoiConfig) -> Self {
        if let Some(script) = koicfg.scripts().iter().find(|s| s.name == itemstr) {
            let mut resolved = script.clone();
            resolved.content = resolve_path_or_content(&script.content);
            return Self::from_script(&resolved);
        }
        Self::script_item()
    }
}

/// 对应 `Script.resolve`：字符串是存在的文件路径则读内容，否则原样当作内容。
pub fn resolve_path_or_content(path_or_content: &str) -> String {
    if path_or_content.is_empty() {
        return String::new();
    }
    match std::fs::metadata(path_or_content) {
        Ok(meta) if meta.is_file() => std::fs::read_to_string(path_or_content).unwrap_or_default(),
        _ => path_or_content.to_string(),
    }
}

/// 对应 `BuiltinItemPresetCatalog`：各前端共享的测试项预设。
#[derive(Debug)]
pub struct BuiltinItemPresetCatalog;

impl BuiltinItemPresetCatalog {
    /// 对应 `ITEMS`。
    pub fn items(preset: &str) -> &'static [&'static str] {
        match preset {
            "ping" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "TEST_PING_MAX_RTT",
                "TEST_PING_SD_RTT",
                "TEST_PING_PACKET_LOSS",
            ],
            "speed" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
                "TEST_HIJACK_DETECTION",
            ],
            "uspeed" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "USPEED_AVERAGE",
                "USPEED_MAX",
                "USPEED_PER_SECOND",
                "UDP_TYPE",
            ],
            "topo" => &["GEOIP_INBOUND", "GEOIP_OUTBOUND"],
            "all" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "TEST_PING_SD_RTT",
                "TEST_PING_MAX_RTT",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
            ],
            _ => &[],
        }
    }

    /// 对应 `COMMAND_ITEMS`。
    pub fn command_names(command: &str) -> &'static [&'static str] {
        match command {
            "analyze" | "topo" => &["GEOIP_INBOUND", "GEOIP_OUTBOUND"],
            "speed" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
            ],
            "uspeed" => &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "USPEED_AVERAGE",
                "USPEED_MAX",
                "USPEED_PER_SECOND",
                "UDP_TYPE",
            ],
            _ => &[],
        }
    }
}

/// 对应 task.py `merge_items` 的名字分派表：按字符串构造测试项（GEOIP 用
/// JS 实现版 `InboundScript`/`OutboundScript`）。
pub fn merge_item_by_name(item_str: &str) -> Option<ItemType> {
    if builtin_script_for(item_str).is_some() {
        return Some(ItemType::from_name(item_str));
    }
    match item_str {
        "GEOIP_INBOUND" | "GEOIP_OUTBOUND" => {
            let mut script = Script {
                r#type: crate::config::model::SCRIPT_TYPE_GOJAJS.to_string(),
                name: item_str.to_string(),
                rank: 1,
                content: default_geo_script(),
            };
            script.content = resolve_path_or_content(&script.content);
            Some(ItemType {
                name: item_str.to_string(),
                script: Some(script),
            })
        }
        "TEST_SCRIPT" => Some(ItemType::script_item()),
        _ => None,
    }
}

/// 从配置脚本列表按名字挑选并构造测试项（对应 `ScriptItem().from_script(script)`）。
pub fn script_item_from_scripts(item_str: &str, scripts: &[Script]) -> Option<ItemType> {
    scripts.iter().find(|s| s.name == item_str).map(ItemType::from_script)
}

/// 按 script.rank 排序（对应 `sorted(self.items, key=lambda x: x.script.rank)`）。
pub fn sort_items_by_rank(items: &mut [ItemType]) {
    items.sort_by_key(|item| item.script.as_ref().map(|s| s.rank).unwrap_or(0));
}

/// 把 config 的脚本列表整体转为测试项目录里可用的名字清单（调试/选择器用）。
pub fn script_names(config: &ScriptCfg) -> Vec<String> {
    config.scripts.iter().map(|s| s.name.clone()).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn registry_ranks_match_python() {
        let rtt = ItemType::from_name("TEST_PING_RTT");
        assert_eq!(rtt.script.as_ref().expect("script").rank, -100);
        let http = ItemType::from_name("TEST_PING_CONN");
        assert_eq!(http.script.as_ref().expect("script").rank, -99);
        let udp = ItemType::from_name("UDP_TYPE");
        assert_eq!(udp.script.as_ref().expect("script").rank, 100);
        let loss = ItemType::from_name("TEST_PING_PACKET_LOSS");
        assert_eq!(loss.script.as_ref().expect("script").rank, 0);
    }

    #[test]
    fn geoip_not_in_registry() {
        // 原版注册表刻意不含 GEOIP（同名字典还原时保持 BaseItem）。
        assert!(builtin_script_for("GEOIP_INBOUND").is_none());
        assert!(builtin_script_for("GEOIP_OUTBOUND").is_none());
    }

    #[test]
    fn unknown_gofunc_falls_back_to_test_script_name() {
        let script = Script {
            r#type: crate::config::model::SCRIPT_TYPE_GOFUNC.to_string(),
            name: "NOT_A_BUILTIN".to_string(),
            rank: 5,
            content: String::new(),
        };
        let item = ItemType::from_script(&script);
        assert_eq!(item.name, "TEST_SCRIPT", "未知 gofunc 名不回改 name（原版行为）");
        assert_eq!(item.script.as_ref().expect("script").name, "NOT_A_BUILTIN");
    }

    #[test]
    fn known_gofunc_takes_script_name() {
        let script = Script {
            r#type: crate::config::model::SCRIPT_TYPE_GOFUNC.to_string(),
            name: "SPEED_AVERAGE".to_string(),
            rank: -97,
            content: String::new(),
        };
        let item = ItemType::from_script(&script);
        assert_eq!(item.name, "SPEED_AVERAGE");
    }

    #[test]
    fn geoip_gofunc_forces_builtin_content() {
        let script = Script {
            r#type: crate::config::model::SCRIPT_TYPE_GOFUNC.to_string(),
            name: "GEOIP_INBOUND".to_string(),
            rank: 1,
            content: "should be replaced".to_string(),
        };
        let item = ItemType::from_script(&script);
        assert_eq!(item.name, "GEOIP_INBOUND");
        let s = item.script.expect("script");
        // 内容被强制替换为内置 geoip 脚本（可能为空：资源未下载时原版也是空串）。
        assert_eq!(s.content, default_geo_script());
    }

    #[test]
    fn presets_match_python_catalog() {
        assert_eq!(
            BuiltinItemPresetCatalog::items("all"),
            &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "TEST_PING_SD_RTT",
                "TEST_PING_MAX_RTT",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
            ]
        );
        assert!(BuiltinItemPresetCatalog::items("nope").is_empty());
        assert_eq!(
            BuiltinItemPresetCatalog::command_names("analyze"),
            &["GEOIP_INBOUND", "GEOIP_OUTBOUND"]
        );
    }

    #[test]
    fn merge_items_sort_by_rank() {
        let mut items = vec![ItemType::from_name("UDP_TYPE"), ItemType::from_name("TEST_PING_RTT")];
        sort_items_by_rank(&mut items);
        assert_eq!(items[0].name, "TEST_PING_RTT");
    }
}
