//! 对应 Python `bot/miaospeed/results.py` 的 `ResultAccumulator` 部分：
//! 协议响应 → 表格数据（列名 → 行值列表）的转换。
//!
//! 多后端合并（`BackendResultMerger`）在 [`crate::backend::merge`]。

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use koipy_core::localization::LanguagePack;
use koipy_core::localization::color;
use koipy_core::miaospeed::{
    MatrixResponse, SlaveEntrySlot, SlaveRequest as ProtocolRequest, SlaveRequestMatrixType, SlaveResponse,
};

use super::domain::BackendError;
use super::task_types::SlaveRuntimeOption;

/// 对应 `ColorResolver.STYLE_KEY`。
pub const STYLE_KEY: &str = "_cell_styles";

/// 结果表需要的语言键集合（对应原版 `lang.Export_*` 属性访问）。
/// 值取自当前语言包；缺键时回落 Python `Translation` 的默认值。
#[derive(Debug, Clone, PartialEq)]
pub struct ResultKeys {
    pub node_name: String,
    pub r#type: String,
    pub thread: String,
    pub http_s_delay: String,
    pub http_delay: String,
    pub https_delay: String,
    pub tls_rtt: String,
    pub delay_rtt: String,
    pub udp_type: String,
    pub avg_speed: String,
    pub up_avg_speed: String,
    pub max_speed: String,
    pub up_max_speed: String,
    pub speed_per_second: String,
    pub up_speed_per_second: String,
    pub max_rtt: String,
    pub max_http: String,
    pub rtt_std_dev: String,
    pub http_std_dev: String,
    pub total_rtt: String,
    pub total_http: String,
    pub http_status_code: String,
    pub packet_loss: String,
    pub hijack: String,
    pub hijack_true: String,
    pub hijack_false: String,
    pub invalid: String,
    pub traffic_used: String,
    // geo 表
    pub region: String,
    pub as_number: String,
    pub org: String,
    pub stack: String,
    pub cluster: String,
    pub inbound_ip_range: String,
    pub inbound_address: String,
    pub detail_region: String,
    pub outbound_ip: String,
    pub outbound_node_name: String,
    pub outbound_count: String,
    pub entrance: String,
    pub backend: String,
    pub mutil_backend: String,
    pub protocol_not_supported: String,
}

impl ResultKeys {
    pub fn from_pack(pack: &LanguagePack) -> Self {
        fn k(pack: &LanguagePack, key: &str, fallback: &str) -> String {
            pack.get_or(key, fallback).to_string()
        }
        Self {
            node_name: k(pack, "Export_NodeName", "节点名称"),
            r#type: k(pack, "Export_Type", "类型"),
            thread: k(pack, "Export_Thread", "线程"),
            http_s_delay: k(pack, "Export_Http-s-Delay", "HTTP(S)延迟"),
            http_delay: k(pack, "Export_HttpDelay", "HTTP延迟"),
            https_delay: k(pack, "Export_HttpsDelay", "HTTPS延迟"),
            tls_rtt: k(pack, "Export_TlsRtt", "TLS RTT"),
            delay_rtt: k(pack, "Export_DelayRtt", "延迟RTT"),
            udp_type: k(pack, "Export_UDPType", "UDP类型"),
            avg_speed: k(pack, "Export_AvgSpeed", "平均速度"),
            up_avg_speed: k(pack, "Export_UpAvgSpeed", "平均上行速度"),
            max_speed: k(pack, "Export_MaxSpeed", "最大速度"),
            up_max_speed: k(pack, "Export_UpMaxSpeed", "最大上行速度"),
            speed_per_second: k(pack, "Export_SpeedPerSecond", "每秒速度"),
            up_speed_per_second: k(pack, "Export_UpSpeedPerSecond", "每秒上行速度"),
            max_rtt: k(pack, "Export_MaxRtt", "MAX RTT"),
            max_http: k(pack, "Export_MaxHttp", "MAX HTTP"),
            rtt_std_dev: k(pack, "Export_RttStdDev", "RTT标准差"),
            http_std_dev: k(pack, "Export_HttpStdDev", "HTTP标准差"),
            total_rtt: k(pack, "Export_TotalRtt", "总RTT"),
            total_http: k(pack, "Export_TotalHttp", "总HTTP"),
            http_status_code: k(pack, "Export_HttpStatusCode", "HTTP状态码"),
            packet_loss: k(pack, "Export_PacketLoss", "丢包率"),
            hijack: k(pack, "Export_Hijack", "测速劫持"),
            hijack_true: k(pack, "Export_Hijack-True", "✅未劫持"),
            hijack_false: k(pack, "Export_Hijack-False", "❌被劫持"),
            invalid: k(pack, "Export_Invalid", "无效字段"),
            traffic_used: k(pack, "Export_TrafficUsed", "消耗流量"),
            region: k(pack, "Export_Region", "地区"),
            as_number: k(pack, "Export_AS", "AS编号"),
            org: k(pack, "Export_Org", "组织"),
            stack: k(pack, "Export_Stack", "栈"),
            cluster: k(pack, "Export_Cluster", "簇"),
            inbound_ip_range: k(pack, "Export_InboundIPRange", "入口ip段"),
            inbound_address: k(pack, "Export_InboundAddress", "入口地址"),
            detail_region: k(pack, "Export_DetailRegion", "详细地区"),
            outbound_ip: k(pack, "Export_OutboundIP", "出口ip"),
            outbound_node_name: k(pack, "Export_OutboundNodeName", "节点名称"),
            outbound_count: k(pack, "Export_OutboundCount", "出口数量"),
            entrance: k(pack, "Export_Entrance", "入口"),
            backend: k(pack, "Export_Backend", "后端"),
            mutil_backend: k(pack, "Export_Mutil-Backend", "集群后端"),
            protocol_not_supported: k(pack, "Export_ProtocolNotSupported", "协议不支持"),
        }
    }
}

/// 对应 `decode_matrix_payload`：解出对象形态的 payload，非对象返回空。
pub fn decode_matrix_payload(payload: Option<&str>) -> Result<Map<String, Value>, BackendError> {
    let Some(payload) = payload else {
        return Ok(Map::new());
    };
    if payload.is_empty() {
        return Ok(Map::new());
    }
    let decoded: Value =
        serde_json::from_str(payload).map_err(|e| BackendError::Protocol(format!("invalid matrix payload: {e}")))?;
    Ok(decoded.as_object().cloned().unwrap_or_default())
}

fn joined_values(value: &Value) -> String {
    match value {
        Value::Array(list) => list
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
        _ => "❌".to_string(),
    }
}

/// 对应 `ResultAccumulator`。
#[derive(Debug)]
pub struct ResultAccumulator {
    request: ProtocolRequest,
    nodes: Vec<Value>,
    keys: ResultKeys,
    /// 对应 `progress_data`：进度帧逐条累积。
    pub progress_data: Map<String, Value>,
    positions: HashMap<String, Vec<usize>>,
    progress_rows: Vec<Option<usize>>,
    completed_nodes: usize,
    final_data: Option<Map<String, Value>>,
    invalid_matrix_count: usize,
    /// geo 任务标志与 runtime（`convert_geo_result` 需要）。
    geo: bool,
    geo_runtime: SlaveRuntimeOption,
}

impl ResultAccumulator {
    pub fn new(request: &ProtocolRequest, nodes: &[Value]) -> Self {
        let keys = ResultKeys::from_pack(&crate::state::builtin_language());
        let mut positions = HashMap::<_, Vec<_>>::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(name) = node.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()) {
                positions.entry(name.to_owned()).or_default().push(index);
            }
        }
        Self {
            request: request.clone(),
            nodes: nodes.to_vec(),
            keys,
            progress_data: Map::new(),
            positions,
            progress_rows: vec![None; nodes.len()],
            completed_nodes: 0,
            final_data: None,
            invalid_matrix_count: 0,
            geo: false,
            geo_runtime: SlaveRuntimeOption::default(),
        }
    }

    pub fn with_keys(mut self, keys: ResultKeys) -> Self {
        self.keys = keys;
        self
    }

    /// 对应 task 层 `contain_geo()` 的判定结果。
    pub fn set_geo(&mut self, runtime: SlaveRuntimeOption) {
        self.geo = true;
        self.geo_runtime = runtime;
    }

    pub fn geo_runtime(&self) -> &SlaveRuntimeOption {
        &self.geo_runtime
    }

    pub fn wants_geo(&self) -> bool {
        self.geo
    }

    fn empty_result(&self) -> Map<String, Value> {
        let mut info = Map::new();
        info.insert(self.keys.node_name.clone(), json!([]));
        info.insert(self.keys.r#type.clone(), json!([]));
        info
    }

    /// 当前进度表的**快照**（不消费内部状态），供实时渲染使用。
    ///
    /// 对应原版 `RealtimeRenderer._clean_result(client, request)` 里读
    /// `client.accumulator.progress_data` 的那一步。
    pub fn snapshot(&self) -> Map<String, Value> {
        self.progress_data.clone()
    }

    /// `start()` 收尾时取最终结果。
    pub fn take_final_result(&mut self) -> Map<String, Value> {
        self.final_data.take().unwrap_or_default()
    }

    /// 对应 `convert_result`：Result 帧 → 完整表格。
    pub fn convert_result(&mut self, response: &SlaveResponse) -> Map<String, Value> {
        let mut info = self.empty_result();
        let slots = self.sort_slots(&response.Result.Results);
        for slot in &slots {
            append(
                &mut info,
                &self.keys.node_name,
                Value::String(slot.ProxyInfo.Name.clone().unwrap_or_default()),
            );
            append(
                &mut info,
                &self.keys.r#type,
                Value::String(slot.ProxyInfo.Type.clone().unwrap_or_default()),
            );
            let matrices = slot.Matrices.clone();
            self.apply_matrices(&mut info, &matrices);
        }
        let threading = self.request.Configs.DownloadThreading;
        self.append_metadata(&mut info, &response.MiaoSpeedVersion, threading);
        self.final_data = Some(info.clone());
        info
    }

    /// 对应 `convert_progress`。
    pub fn convert_progress(&mut self, response: &SlaveResponse) -> &Map<String, Value> {
        let record = &response.Progress.Record;
        let Some(position) = self.progress_position(record) else {
            return &self.progress_data;
        };
        if self.progress_rows[position].is_some() {
            return &self.progress_data;
        }
        self.progress_rows[position] = Some(self.completed_nodes);
        self.completed_nodes += 1;
        let mut info = std::mem::take(&mut self.progress_data);
        append(
            &mut info,
            &self.keys.node_name,
            Value::String(record.ProxyInfo.Name.clone().unwrap_or_default()),
        );
        append(
            &mut info,
            &self.keys.r#type,
            Value::String(record.ProxyInfo.Type.clone().unwrap_or_default()),
        );
        self.apply_matrices(&mut info, &record.Matrices);
        let threading = self.request.Configs.DownloadThreading;
        let version = response.MiaoSpeedVersion.clone();
        self.append_metadata(&mut info, &version, threading);
        self.progress_data = info;
        &self.progress_data
    }

    fn progress_position(&self, record: &SlaveEntrySlot) -> Option<usize> {
        let candidates = self.positions.get(record.ProxyInfo.Name.as_deref()?)?;
        if let [position] = candidates.as_slice() {
            return Some(*position);
        }
        if record.Grouping.is_empty() {
            return None;
        }
        let mut matches = candidates.iter().copied().filter(|&index| {
            self.request
                .Nodes
                .get(index)
                .is_some_and(|node| node.Name == record.Grouping)
        });
        let position = matches.next()?;
        matches.next().is_none().then_some(position)
    }

    pub(super) fn completed_nodes(&self) -> usize {
        self.completed_nodes
    }

    pub(super) fn try_recover_progress(&mut self) -> bool {
        let total = self.nodes.len();
        if self.geo || total == 0 || self.completed_nodes != total {
            return false;
        }
        let Some(rows) = self.progress_rows.iter().copied().collect::<Option<Vec<_>>>() else {
            return false;
        };
        let mut data = self.progress_data.clone();
        for (key, value) in &mut data {
            if let Value::Array(values) = value
                && !reorder_rows(values, &rows)
            {
                return false;
            }
            if key == STYLE_KEY
                && let Value::Object(styles) = value
            {
                for values in styles.values_mut().filter_map(Value::as_array_mut) {
                    if !reorder_rows(values, &rows) {
                        return false;
                    }
                }
            }
        }
        self.final_data = Some(data);
        true
    }

    /// 对应 `convert_geo_result`：委托给 `backend::geo::cleaning_geo`。
    pub fn convert_geo_result(&mut self, data: &Value) {
        let raw_slots = data
            .get("Result")
            .and_then(|r| r.get("Results"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let runtime = self.geo_runtime.clone();
        let mut info = crate::backend::geo::cleaning_geo(&raw_slots, &runtime, &self.keys);
        let version = data
            .get("MiaoSpeedVersion")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let threading = self.request.Configs.DownloadThreading;
        self.append_metadata(&mut info, &version, threading);
        self.final_data = Some(info);
    }

    /// 对应 `apply_matrices`。
    pub fn apply_matrices(&mut self, info: &mut Map<String, Value>, matrices: &[MatrixResponse]) {
        for matrix in matrices {
            let payload = match decode_matrix_payload(matrix.Payload.as_deref()) {
                Ok(p) => p,
                Err(err) => {
                    // 原版会向调用链抛协议错误；这里按告警吞掉单个坏帧，
                    // 保持其余矩阵可用（与 service 层的错误兜底语义一致）。
                    tracing::warn!("invalid matrix payload: {err}");
                    continue;
                }
            };
            if payload.is_empty() {
                if matrix.Type == Some(SlaveRequestMatrixType::Invalid) {
                    self.invalid_matrix_count += 1;
                    let key = format!("{}{}", self.keys.invalid, self.invalid_matrix_count);
                    let dashes = vec![Value::String("-".to_string()); self.nodes.len()];
                    info.insert(key, Value::Array(dashes));
                }
                continue;
            }
            let Some(matrix_type) = matrix.Type else {
                continue;
            };
            self.dispatch(info, matrix_type, &payload);
        }
    }

    fn dispatch(
        &mut self,
        info: &mut Map<String, Value>,
        matrix_type: SlaveRequestMatrixType,
        payload: &Map<String, Value>,
    ) {
        match matrix_type {
            SlaveRequestMatrixType::TestPingConn => {
                let key = self.http_delay_key();
                append(info, &key, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::TestPingRtt => {
                let address = self.request.Configs.PingAddress.to_lowercase();
                let key = if address.contains("https") {
                    self.keys.tls_rtt.clone()
                } else {
                    self.keys.delay_rtt.clone()
                };
                append(info, &key, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::TestScript => {
                let key = payload_str(payload, "Key");
                if key.is_empty() || key == self.keys.http_s_delay || key == self.keys.http_delay {
                    return;
                }
                let text = payload
                    .get("Text")
                    .cloned()
                    .unwrap_or_else(|| Value::String("N/A".to_string()));
                append(info, &key, text);
                let style = extract_script_style(payload);
                append_style_cell(info, &key, style);
            }
            SlaveRequestMatrixType::UdpType => {
                append(
                    info,
                    &self.keys.udp_type,
                    payload_value(payload, "Value", Value::String(String::new())),
                );
            }
            SlaveRequestMatrixType::SpeedAverage => {
                append(info, &self.keys.avg_speed, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::UspeedAverage => {
                append(info, &self.keys.up_avg_speed, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::SpeedMax => {
                append(info, &self.keys.max_speed, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::UspeedMax => {
                append(info, &self.keys.up_max_speed, payload_value(payload, "Value", json!(0)));
            }
            SlaveRequestMatrixType::SpeedPerSecond => {
                let speeds = payload.get("Speeds").cloned().unwrap_or_else(|| json!([]));
                append(info, &self.keys.speed_per_second, speeds);
            }
            SlaveRequestMatrixType::UspeedPerSecond => {
                let speeds = payload.get("Speeds").cloned().unwrap_or_else(|| json!([]));
                append(info, &self.keys.up_speed_per_second, speeds);
            }
            SlaveRequestMatrixType::TestPingMaxRtt => {
                append(info, &self.keys.max_rtt, payload_value(payload, "Value", json!(-1)));
            }
            SlaveRequestMatrixType::TestPingMaxConn => {
                append(info, &self.keys.max_http, payload_value(payload, "Value", json!(-1)));
            }
            SlaveRequestMatrixType::TestPingSdRtt => {
                append(info, &self.keys.rtt_std_dev, payload_value(payload, "Value", json!(-1)));
            }
            SlaveRequestMatrixType::TestPingSdConn => {
                append(
                    info,
                    &self.keys.http_std_dev,
                    payload_value(payload, "Value", json!(-1)),
                );
            }
            SlaveRequestMatrixType::TestPingTotalRtt => {
                let joined = payload.get("Values").map(joined_values).unwrap_or_default();
                append(info, &self.keys.total_rtt, Value::String(joined));
            }
            SlaveRequestMatrixType::TestPingTotalConn => {
                let joined = payload.get("Values").map(joined_values).unwrap_or_default();
                append(info, &self.keys.total_http, Value::String(joined));
            }
            SlaveRequestMatrixType::TestHttpCode => {
                let joined = payload.get("Values").map(joined_values).unwrap_or_default();
                append(info, &self.keys.http_status_code, Value::String(joined));
            }
            SlaveRequestMatrixType::TestPingPacketLoss => {
                append(info, &self.keys.packet_loss, payload_value(payload, "Value", json!(-1)));
            }
            SlaveRequestMatrixType::TestHijackDetection => {
                let speed_ip = payload_str(payload, "SpeedIP");
                let real_ip = payload_str(payload, "RealIP");
                let value = if speed_ip.is_empty() || real_ip.is_empty() {
                    Value::String("N/A".to_string())
                } else if speed_ip == real_ip {
                    Value::String(self.keys.hijack_true.clone())
                } else {
                    Value::String(self.keys.hijack_false.clone())
                };
                append(info, &self.keys.hijack, value);
            }
            _ => {}
        }
    }

    fn http_delay_key(&self) -> String {
        let ping_address = &self.request.Configs.PingAddress;
        if !ping_address.is_empty() {
            if ping_address.split("://").next() == Some("https") {
                return self.keys.https_delay.clone();
            }
            return self.keys.http_delay.clone();
        }
        self.keys.http_s_delay.clone()
    }

    /// 对应 `_sort_slots`：按参考节点名的出现顺序对齐槽位。
    fn sort_slots(&self, slots: &[SlaveEntrySlot]) -> Vec<SlaveEntrySlot> {
        let mut order: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let name = node.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            order.entry(name).or_default().push(index);
        }
        let mut occurrences: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut keyed: Vec<(usize, SlaveEntrySlot)> = slots
            .iter()
            .map(|slot| {
                let name = slot.ProxyInfo.Name.clone().unwrap_or_default();
                let occurrence = occurrences.entry(name.clone()).or_insert(0);
                let occ = *occurrence;
                *occurrence += 1;
                let candidates = order.get(&name).cloned().unwrap_or_default();
                let index = if occ < candidates.len() {
                    candidates[occ]
                } else {
                    self.nodes.len()
                };
                (index, slot.clone())
            })
            .collect();
        keyed.sort_by_key(|(index, _)| *index);
        keyed.into_iter().map(|(_, slot)| slot).collect()
    }

    fn append_metadata(&self, info: &mut Map<String, Value>, version: &str, threading: i64) {
        info.insert(self.keys.thread.clone(), json!(threading));
        info.insert("version".to_string(), Value::String(version.to_string()));
    }
}

fn reorder_rows(values: &mut Vec<Value>, rows: &[usize]) -> bool {
    if values.len() != rows.len() {
        return false;
    }
    *values = rows.iter().map(|&row| std::mem::take(&mut values[row])).collect();
    true
}

fn append(info: &mut Map<String, Value>, key: &str, value: Value) {
    info.entry(key.to_string())
        .and_modify(|v| {
            if let Value::Array(list) = v {
                list.push(value.clone());
            }
        })
        .or_insert_with(|| Value::Array(vec![value]));
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use koipy_core::miaospeed::SlaveRequestNode;

    fn report(name: &str, grouping: &str, ping: Option<u32>) -> SlaveResponse {
        let matrices = ping.map_or_else(Vec::new, |value| {
            vec![json!({"Type": "TEST_PING_CONN", "Payload": json!({"Value": value}).to_string()})]
        });
        SlaveResponse::from_obj(&json!({"Progress": {"Index": 0, "Record": {
            "Grouping": grouping, "ProxyInfo": {"Name": name, "Type": "ss"}, "Matrices": matrices,
        }}}))
    }

    #[test]
    fn recovery_verifies_node_identity_and_restores_subscription_order() {
        let request = ProtocolRequest {
            Nodes: ["0", "1", "2"]
                .map(|name| SlaveRequestNode {
                    Name: name.to_owned(),
                    ..Default::default()
                })
                .to_vec(),
            ..Default::default()
        };
        let nodes = [
            json!({"name": "same"}),
            json!({"name": "other"}),
            json!({"name": "same"}),
        ];
        let mut acc = ResultAccumulator::new(&request, &nodes);
        acc.convert_progress(&report("unknown", "0", Some(99)));
        acc.convert_progress(&report("same", "", Some(99)));
        acc.convert_progress(&report("same", "2", Some(30)));
        acc.convert_progress(&report("same", "2", Some(99)));
        acc.convert_progress(&report("other", "", Some(20)));
        assert_eq!(acc.completed_nodes(), 2);
        assert!(!acc.try_recover_progress());
        acc.convert_progress(&report("same", "0", Some(10)));
        assert!(acc.try_recover_progress());
        let data = acc.take_final_result();
        assert_eq!(data.get(&acc.keys.node_name), Some(&json!(["same", "other", "same"])));
        assert_eq!(data.get(&acc.http_delay_key()), Some(&json!([10, 20, 30])));
    }

    #[test]
    fn recovery_rejects_incomplete_columns_and_geo_tasks() {
        let nodes = [json!({"name": "a"}), json!({"name": "b"})];
        let mut acc = ResultAccumulator::new(&ProtocolRequest::default(), &nodes);
        acc.convert_progress(&report("a", "", Some(10)));
        acc.convert_progress(&report("b", "", None));
        assert!(!acc.try_recover_progress());

        let mut acc = ResultAccumulator::new(&ProtocolRequest::default(), &nodes[..1]);
        acc.set_geo(SlaveRuntimeOption::default());
        acc.convert_progress(&report("a", "", Some(10)));
        assert!(!acc.try_recover_progress());
    }
}

fn payload_value(payload: &Map<String, Value>, key: &str, default: Value) -> Value {
    payload.get(key).cloned().unwrap_or(default)
}

fn payload_str(payload: &Map<String, Value>, key: &str) -> String {
    payload.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 对应 `ColorResolver.extract_script_style`：仅取 Background 色。
pub fn extract_script_style(payload: &Map<String, Value>) -> Map<String, Value> {
    let mut style = Map::new();
    let Some(bg) = payload
        .get("Background")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return style;
    };
    if let Some(hex) = normalize_color(bg) {
        style.insert("bg".to_string(), Value::String(hex));
    }
    style
}

/// 对应 `ColorResolver.normalize_color`：CSV RGB → hex，其余交给
/// localization 的 PIL 对齐解析器。
pub fn normalize_color(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(hex) = parse_csv_rgb(text) {
        return Some(hex);
    }
    color::parse(text)
}

fn parse_csv_rgb(text: &str) -> Option<String> {
    let csv_text = text.replace('，', ",").trim().to_string();
    let trimmed = csv_text.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .map(str::trim)
        .unwrap_or(trimmed);
    if !inner.contains(',') || inner.chars().any(char::is_alphabetic) {
        return None;
    }
    let parts: Vec<&str> = inner.split(',').collect();
    if parts.len() < 3 {
        return None;
    }
    let mut values = Vec::new();
    for part in parts.iter().take(3) {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        let value: f64 = part.parse().ok()?;
        let value = value as i64;
        if !(0..=255).contains(&value) {
            return None;
        }
        values.push(value);
    }
    Some(format!("#{:02x}{:02x}{:02x}", values[0], values[1], values[2]))
}

/// 对应 `ColorResolver.append_style_cell`。
pub fn append_style_cell(info: &mut Map<String, Value>, key: &str, style: Map<String, Value>) {
    let style_map = info
        .entry(STYLE_KEY.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(map) = style_map {
        let cells = map.entry(key.to_string()).or_insert_with(|| Value::Array(vec![]));
        if let Value::Array(list) = cells {
            list.push(Value::Object(style));
        }
    }
}
