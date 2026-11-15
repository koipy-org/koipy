//! 对应 Python `bot/miaospeed/request.py`：请求归一化、矩阵构造与签名。

use serde_json::{Map, Value};

use koipy_core::config::model::{MiaoSpeedSlave, RuntimeCfg};
use koipy_core::miaospeed::{
    Script as MiaoSpeedScript, ScriptType, SlaveRequest, SlaveRequestBasics, SlaveRequestConfigs,
    SlaveRequestMatrixEntry, SlaveRequestMatrixType, SlaveRequestNode, SlaveRequestOptions, VendorType,
};
use koipy_core::types::items::{self, ItemType};

use super::domain::{BackendRunMetadata, BackendRunSpec};
use super::task_types::{OUTPUT_IMAGE, SlaveRuntimeOption, TaskRequest};

/// 对应 `DEFAULT_BUILD_TOKEN`（原样复刻的默认构建令牌）。
pub const DEFAULT_BUILD_TOKEN: &str = "MIAOKO4|580JxAo049R|GEnERAl|1X571R930|T0kEN";

/// 矩阵项的参数工厂（对应 `MatrixParamsFactory`）：
/// `_empty_params` → ""，`_zero_params` → "0"，`_script_name` → 脚本名。
fn params_for(item: &ItemType) -> String {
    match item.name.as_str() {
        "SPEED_AVERAGE" | "SPEED_MAX" | "SPEED_PER_SECOND" | "USPEED_PER_SECOND" | "USPEED_AVERAGE" | "USPEED_MAX"
        | "UDP_TYPE" => "0".to_string(),
        "TEST_SCRIPT" | "GEOIP_INBOUND" | "GEOIP_OUTBOUND" => {
            item.script.as_ref().map(|s| s.name.clone()).unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// 矩阵类型映射（对应 `MATRIX_RULES` 的键集合）。不在表里的名字被跳过。
fn matrix_type_for(name: &str) -> Option<SlaveRequestMatrixType> {
    let t = match name {
        "TEST_SCRIPT" => SlaveRequestMatrixType::TestScript,
        "TEST_PING_RTT" => SlaveRequestMatrixType::TestPingRtt,
        "TEST_PING_MAX_RTT" => SlaveRequestMatrixType::TestPingMaxRtt,
        "TEST_PING_MAX_CONN" => SlaveRequestMatrixType::TestPingMaxConn,
        "TEST_PING_SD_RTT" => SlaveRequestMatrixType::TestPingSdRtt,
        "TEST_PING_SD_CONN" => SlaveRequestMatrixType::TestPingSdConn,
        "TEST_PING_CONN" => SlaveRequestMatrixType::TestPingConn,
        "TEST_HTTP_CODE" => SlaveRequestMatrixType::TestHttpCode,
        "TEST_PING_TOTAL_CONN" => SlaveRequestMatrixType::TestPingTotalConn,
        "TEST_PING_TOTAL_RTT" => SlaveRequestMatrixType::TestPingTotalRtt,
        "SPEED_AVERAGE" => SlaveRequestMatrixType::SpeedAverage,
        "SPEED_MAX" => SlaveRequestMatrixType::SpeedMax,
        "SPEED_PER_SECOND" => SlaveRequestMatrixType::SpeedPerSecond,
        "USPEED_PER_SECOND" => SlaveRequestMatrixType::UspeedPerSecond,
        "USPEED_AVERAGE" => SlaveRequestMatrixType::UspeedAverage,
        "USPEED_MAX" => SlaveRequestMatrixType::UspeedMax,
        "UDP_TYPE" => SlaveRequestMatrixType::UdpType,
        "GEOIP_INBOUND" => SlaveRequestMatrixType::GeoipInbound,
        "GEOIP_OUTBOUND" => SlaveRequestMatrixType::GeoipOutbound,
        "TEST_PING_PACKET_LOSS" => SlaveRequestMatrixType::TestPingPacketLoss,
        "TEST_HIJACK_DETECTION" => SlaveRequestMatrixType::TestHijackDetection,
        _ => return None,
    };
    Some(t)
}

/// 对应 `build_request_matrix`：把任务测试项翻译成协议矩阵项，无副作用。
pub fn build_request_matrix(items: Option<&[ItemType]>) -> Vec<SlaveRequestMatrixEntry> {
    let Some(items) = items else {
        return Vec::new();
    };
    if items.is_empty() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for item in items {
        let Some(matrix_type) = matrix_type_for(&item.name) else {
            continue;
        };
        entries.push(SlaveRequestMatrixEntry {
            Type: matrix_type,
            Params: params_for(item),
        });
    }
    entries
}

/// 对应 `resolve_runtime_options`：返回归一化副本，不改输入。
pub fn resolve_runtime_options(runtime: &SlaveRuntimeOption, defaults: Option<&RuntimeCfg>) -> SlaveRuntimeOption {
    let mut resolved = runtime.clone();
    // 原版 `defaults or CONFIG.runtime`：未注入配置时用内置默认值兜底。
    let fallback = RuntimeCfg::default();
    let defaults = defaults.unwrap_or(&fallback);
    if resolved.ipstack.is_none() {
        resolved.ipstack = defaults.ipstack;
    }
    if resolved.entrance.is_none() {
        resolved.entrance = defaults.entrance;
    }
    if resolved.output.is_none() {
        resolved.output = Some(OUTPUT_IMAGE.to_string());
    }
    if resolved.speedFiles.is_empty() {
        resolved.speedFiles = defaults.speedFiles.clone().unwrap_or_default();
    }
    if resolved.protectContent.is_none() {
        resolved.protectContent = defaults.protectContent;
    }
    if resolved.enableDNSInject.is_none() {
        resolved.enableDNSInject = defaults.enableDNSInject;
    }
    resolved
}

/// 对应 `normalize_slave`：补一个合法的 WebSocket path。
pub fn normalize_slave(slave: &MiaoSpeedSlave) -> MiaoSpeedSlave {
    let mut normalized = slave.clone();
    let empty_path = normalized.path.as_deref().map(str::is_empty).unwrap_or(true);
    if empty_path {
        normalized.path = Some("/".to_string());
    }
    normalized
}

/// 对应 `MiaoSpeedRequestFactory`：单/多后端流程构造同一个协议请求。
#[derive(Debug)]
pub struct MiaoSpeedRequestFactory;

#[derive(Debug)]
pub struct BuiltRequest {
    pub spec: BackendRunSpec,
    pub config: SlaveRequestConfigs,
}

impl MiaoSpeedRequestFactory {
    /// 对应 `build`。
    ///
    /// `app_version` / `default_invoker` 由调用方（service）从 bot 状态取。
    pub fn build(
        &self,
        task_request: &TaskRequest,
        slave: &MiaoSpeedSlave,
        backend_index: usize,
        backend_total: usize,
        app_version: &str,
        default_invoker: &str,
    ) -> Result<BuiltRequest, koipy_core::Error> {
        let normalized_slave = normalize_slave(slave);
        let mut source_config = SlaveRequestConfigs::from_option(&normalized_slave.option);
        source_config.merge_runtime(
            Some(&runtime_for_merge(&task_request.runtime)),
            Some(&task_request.dns_conf),
            Some(&task_request.hosts_conf),
        );
        source_config.check()?;

        let mut protocol_request = SlaveRequest {
            Basics: SlaveRequestBasics {
                ID: task_request.task.site.clone(),
                Slave: normalized_slave.id.clone().unwrap_or_default(),
                SlaveName: normalized_slave.comment.clone(),
                Invoker: normalized_slave
                    .invoker
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| default_invoker.to_string()),
                Version: app_version.to_string(),
            },
            Options: SlaveRequestOptions {
                Filter: String::new(),
                Matrices: build_request_matrix(Some(&task_request.items)),
            },
            Configs: source_config,
            Vendor: VendorType::Clash,
            Nodes: Vec::new(),
            Extra: Value::Object(Map::new()),
            RandomSequence: String::new(),
            Challenge: String::new(),
        };
        protocol_request.Nodes = task_request
            .proxies
            .iter()
            .enumerate()
            .map(|(index, node)| SlaveRequestNode {
                Name: index.to_string(),
                Payload: node_to_payload(node),
            })
            .collect();
        protocol_request.apply_extra(Some(&Value::Object(task_request.extra.clone())));
        append_scripts(&mut protocol_request, &task_request.items);
        // 原版 BuiltRequest.config 与 request.Configs 是同一对象，apply_extra 的版本提升要同步。
        let config = protocol_request.Configs.clone();
        Ok(BuiltRequest {
            spec: BackendRunSpec {
                slave: normalized_slave,
                request: protocol_request,
                nodes: task_request.proxies.clone(),
                metadata: BackendRunMetadata {
                    index: backend_index,
                    total: backend_total.max(1),
                },
            },
            config,
        })
    }
}

/// runtime 局部对象 → 协议层 `SlaveRuntimeOption`（merge_runtime 只读那几个字段）。
fn runtime_for_merge(runtime: &SlaveRuntimeOption) -> koipy_core::miaospeed::types::SlaveRuntimeOption {
    koipy_core::miaospeed::types::SlaveRuntimeOption {
        pingURL: runtime.pingURL.clone(),
        speedFiles: runtime.speedFiles.clone(),
        speedThreads: runtime.speedThreads,
        stunURL: runtime.stunURL.clone(),
        duration: runtime.duration,
        enableDNSInject: runtime.enableDNSInject,
    }
}

/// 节点字典 → payload 字符串。
///
/// **原版是 `str(node)`，即 Python `dict` 的 repr**（单引号、`", "`/`": "` 分隔、
/// `True/False/None`）——不是 JSON。后端按 Python 字面量解析 payload，
/// 用 JSON 的双引号形态会被整体跳过（表现为「有节点但结果为空」）。
fn node_to_payload(node: &serde_json::Value) -> String {
    match node {
        // 订阅里可能直接给节点链接（原版 `str("ss://…")` 也是带引号的）
        serde_json::Value::String(s) => s.clone(),
        other => python_repr(other),
    }
}

/// Python `repr()`：`None`/`True`/`False`、单引号字符串、`[a, b]`、`{k: v}`。
pub fn python_repr(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "None".to_string(),
        serde_json::Value::Bool(true) => "True".to_string(),
        serde_json::Value::Bool(false) => "False".to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => python_str_repr(s),
        serde_json::Value::Array(items) => {
            format!("[{}]", items.iter().map(python_repr).collect::<Vec<_>>().join(", "))
        }
        serde_json::Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", python_str_repr(k), python_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python `repr(str)`：默认单引号；含单引号且不含双引号时改用双引号。
fn python_str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// 对应 `MiaoSpeedRequestFactory._append_scripts`。
fn append_scripts(request: &mut SlaveRequest, items: &[ItemType]) {
    for item in items {
        let Some(script) = &item.script else {
            continue;
        };
        if !script.content.is_empty() {
            let script_type = if items::is_geo_item(&script.name) {
                ScriptType::Ip
            } else {
                ScriptType::Media
            };
            request.Configs.Scripts.push(MiaoSpeedScript {
                ID: script.name.clone(),
                Type: script_type.as_str().to_string(),
                Content: script.content.clone(),
                TimeoutMillis: 0,
            });
        } else if !items::is_builtin_item(&item.name) {
            tracing::warn!(
                "Item: {} has no script content. 测试项: {} 没有脚本内容",
                item.name,
                item.name
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn matrix_rules_match_python_table() {
        let items = vec![
            ItemType::from_name("TEST_PING_RTT"),
            ItemType::from_name("TEST_PING_CONN"),
            ItemType::from_name("SPEED_AVERAGE"),
            ItemType::from_name("SPEED_MAX"),
            ItemType::from_name("SPEED_PER_SECOND"),
            ItemType::from_name("UDP_TYPE"),
            ItemType::from_name("TEST_PING_PACKET_LOSS"),
            ItemType::from_name("TEST_HIJACK_DETECTION"),
        ];
        let entries = build_request_matrix(Some(&items));
        let names: Vec<&str> = entries.iter().map(|e| e.Type.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
                "TEST_PING_PACKET_LOSS",
                "TEST_HIJACK_DETECTION",
            ]
        );
        // 速度项 params="0"，ping 项 params=""
        assert_eq!(entries[0].Params, "");
        assert_eq!(entries[2].Params, "0");
    }

    #[test]
    fn test_script_params_use_script_name() {
        let mut item = ItemType::script_item();
        item.script = Some(koipy_core::config::model::Script {
            r#type: "gojajs".to_string(),
            name: "mytest".to_string(),
            rank: 3,
            content: "console.log(1)".to_string(),
        });
        let entries = build_request_matrix(Some(&[item]));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].Type.as_str(), "TEST_SCRIPT");
        assert_eq!(entries[0].Params, "mytest");
    }

    #[test]
    fn empty_or_unknown_items_are_skipped() {
        assert!(build_request_matrix(None).is_empty());
        assert!(build_request_matrix(Some(&[])).is_empty());
        let unknown = vec![ItemType::base()];
        assert!(build_request_matrix(Some(&unknown)).is_empty(), "BASE 不在规则表");
    }

    #[test]
    fn resolve_runtime_fills_defaults() {
        let defaults = RuntimeCfg::default();
        let runtime = SlaveRuntimeOption::default();
        let resolved = resolve_runtime_options(&runtime, Some(&defaults));
        assert_eq!(resolved.ipstack, Some(true));
        assert_eq!(resolved.entrance, Some(true));
        assert_eq!(resolved.output.as_deref(), Some("image"));
        assert!(!resolved.speedFiles.is_empty());
        assert_eq!(resolved.protectContent, Some(false));
        assert_eq!(resolved.enableDNSInject, Some(false));
        // 输入未被修改
        assert_eq!(SlaveRuntimeOption::default(), runtime);
    }

    /// 回归：未注入配置时也要回落内置 CONFIG.runtime，否则 entrance 为空会删掉「入口ip段」列。
    #[test]
    fn resolve_runtime_without_defaults_uses_builtin_runtime() {
        let resolved = resolve_runtime_options(&SlaveRuntimeOption::default(), None);
        assert_eq!(resolved.entrance, Some(true));
        assert_eq!(resolved.ipstack, Some(true));
        assert_eq!(resolved.output.as_deref(), Some("image"));
        assert!(!resolved.speedFiles.is_empty());
    }

    #[test]
    fn normalize_slave_fills_path() {
        let slave = MiaoSpeedSlave {
            path: None,
            ..Default::default()
        };
        let normalized = normalize_slave(&slave);
        assert_eq!(normalized.path.as_deref(), Some("/"));
        // 原样不动输入
        assert!(slave.path.is_none());
    }
}

#[cfg(test)]
mod payload_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// payload 必须是 Python `str(dict)`（后端按 Python 字面量解析）。
    /// 期望值取自 Python 原版实跑输出，逐字节对齐。
    #[test]
    fn node_payload_matches_python_str() {
        let node = serde_json::json!({
            "name": "HK-01",
            "type": "ss",
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-256-gcm",
            "password": "pw",
            "udp": true,
            "ws-opts": {"path": "/ws", "headers": {"Host": "a.b"}},
            "skip-cert-verify": false
        });
        assert_eq!(
            node_to_payload(&node),
            "{'name': 'HK-01', 'type': 'ss', 'server': '1.2.3.4', 'port': 8388, \
             'cipher': 'aes-256-gcm', 'password': 'pw', 'udp': True, \
             'ws-opts': {'path': '/ws', 'headers': {'Host': 'a.b'}}, 'skip-cert-verify': False}"
        );
    }

    #[test]
    fn python_str_repr_quoting_rules() {
        assert_eq!(python_repr(&serde_json::json!("plain")), "'plain'");
        assert_eq!(python_repr(&serde_json::json!("it's")), "\"it's\"");
        assert_eq!(python_repr(&serde_json::json!(null)), "None");
        assert_eq!(python_repr(&serde_json::json!([1, "a"])), "[1, 'a']");
    }
}
