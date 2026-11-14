//! 对应 Python `utils/cleaner.py::ResultCleaner` 中 geo 聚类相关的纯函数：
//! `normalize_proxy_type` / `ip_mask` / `get_stack` / `cleaning_geo` /
//! `cleaning_geo_multi`（MS-04 依赖，cleaner 全量清洗属 SUB-03）。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};

use serde_json::{Map, Value, json};

use super::super::miaospeed::results::ResultKeys;
use super::super::miaospeed::task_types::SlaveRuntimeOption;

// ---------------------------------------------------------------------------
// 基础纯函数
// ---------------------------------------------------------------------------

/// 对应 `ResultCleaner.normalize_proxy_type`。
///
/// 实现已收敛到 `koipy_core::cleaner::result::normalize_proxy_type`（`ResultCleaner`
/// 本身也要用它），这里只做转发，避免两处逻辑漂移。
pub fn normalize_proxy_type(value: &Value) -> String {
    koipy_core::cleaner::result::normalize_proxy_type(value)
}

/// 2.1.1 的 `IPV6_MASKED_GROUPS`：IPv6 固定打码末尾 4 组。
const IPV6_MASKED_GROUPS: usize = 4;

/// 对应 `ResultCleaner.ip_mask`（2.1.1 起基于 `ipaddress` 实现）。
pub fn ip_mask(ip_str: &str, mask_level: usize) -> String {
    let raw = ip_str.split('%').next().unwrap_or("").trim();
    if raw.is_empty() {
        return String::new();
    }
    let addr: IpAddr = match raw.parse() {
        Ok(addr) => addr,
        Err(_) => return String::new(),
    };
    match addr {
        IpAddr::V4(v4) => {
            let parts: Vec<String> = v4.octets().iter().map(u8::to_string).collect();
            let keep = parts.len().saturating_sub(mask_level);
            let mut masked: Vec<String> = parts[..keep].to_vec();
            masked.extend(vec!["*".to_string(); parts.len() - keep]);
            masked.join(".")
        }
        IpAddr::V6(v6) => {
            let octets = v6.octets();
            // Python 的 `ipv4_mapped`：::ffff:a.b.c.d 退回 IPv4 分支。
            if octets[..10] == [0; 10] && octets[10] == 0xff && octets[11] == 0xff {
                let mapped = Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]);
                return ip_mask(&mapped.to_string(), mask_level);
            }
            let groups: Vec<String> = octets
                .chunks(2)
                .map(|pair| format!("{:02x}{:02x}", pair[0], pair[1]))
                .collect();
            let keep = groups.len().saturating_sub(IPV6_MASKED_GROUPS);
            let mut masked: Vec<String> = groups[..keep].to_vec();
            masked.extend(vec!["****".to_string(); groups.len() - keep]);
            masked.join(":")
        }
    }
}

/// 对应 `ResultCleaner.get_stack`。
pub fn get_stack(payload: &Map<String, Value>) -> String {
    let stack1 = truthy(payload.get("IPv4Stack"));
    let stack2 = truthy(payload.get("IPv6Stack"));
    if stack1 && stack2 {
        "46".to_string()
    } else if stack1 {
        "4".to_string()
    } else if stack2 {
        "6".to_string()
    } else {
        String::new()
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Array(list)) => !list.is_empty(),
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

fn main_stack_field(payload: &Map<String, Value>, field: &str) -> String {
    payload
        .get("MainStack")
        .and_then(|m| m.get(field))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// cleaning_geo
// ---------------------------------------------------------------------------

/// 对应 `ResultCleaner.cleaning_geo`：单后端 GEOIP 结果 → 入口/出口两张表。
pub fn cleaning_geo(res: &[Value], runtime: &SlaveRuntimeOption, keys: &ResultKeys) -> Map<String, Value> {
    let k = keys;
    let mut inbound: Map<String, Value> = Map::new();
    let mut outbound: Map<String, Value> = Map::new();
    for (target, cols) in [
        (
            &mut inbound,
            vec![
                k.region.clone(),
                k.as_number.clone(),
                k.org.clone(),
                k.stack.clone(),
                k.cluster.clone(),
                k.inbound_ip_range.clone(),
                k.inbound_address.clone(),
                k.detail_region.clone(),
            ],
        ),
        (
            &mut outbound,
            vec![
                k.region.clone(),
                k.as_number.clone(),
                k.org.clone(),
                k.stack.clone(),
                k.cluster.clone(),
                k.outbound_ip.clone(),
                k.inbound_address.clone(),
                k.outbound_node_name.clone(),
            ],
        ),
    ] {
        for col in cols {
            target.insert(col, json!([]));
        }
    }

    for noderesult in res {
        let Some(matrices) = noderesult.get("Matrices").and_then(Value::as_array) else {
            continue;
        };
        for m in matrices {
            let raw_payload = m.get("Payload").and_then(Value::as_str).unwrap_or("");
            let Ok(payload_value) = serde_json::from_str::<Value>(raw_payload) else {
                continue;
            };
            let Some(payload) = payload_value.as_object() else {
                continue;
            };
            let mtype = m.get("Type").and_then(Value::as_str).unwrap_or("");
            if mtype == "GEOIP_INBOUND" {
                // region
                // KI-002：原版 CN 分支曾把 region 追加两次，使「地区」列比其他列长 1，
                // 重建入口表时按下标取列 → 地区整列错位一格（SG 显示成 CN）。
                // 已与原版同步修正：每个矩阵只追加一次 region。
                let mut region = main_stack_field(payload, "country_code");
                region = region.trim().to_string();
                if region.chars().count() > 2 {
                    let region2: String = region.chars().skip(2).collect();
                    region = region.chars().take(2).collect::<String>().to_uppercase();
                    append_str(&mut inbound, &k.detail_region, &region2);
                } else {
                    append_str(&mut inbound, &k.detail_region, "-");
                }
                append_str(&mut inbound, &k.region, &region);
                // asn
                append_str(
                    &mut inbound,
                    &k.as_number,
                    &format!("AS{}", main_stack_field(payload, "asn")),
                );
                // org
                let org = org_of(payload);
                append_str(&mut inbound, &k.org, &org);
                // stack
                append_str(&mut inbound, &k.stack, &get_stack(payload));
                // cluster
                let cluster = payload_stack_len(payload, "IPv6Stack") + payload_stack_len(payload, "IPv4Stack");
                append_num(&mut inbound, &k.cluster, cluster as i64);
                // inbound ip+address
                let ip = main_stack_field(payload, "ip");
                append_str(&mut inbound, &k.inbound_ip_range, &ip_mask(&ip, 2));
                append_str(&mut inbound, &k.inbound_address, &ip);
            } else if mtype == "GEOIP_OUTBOUND" {
                let mut out_region = main_stack_field(payload, "country_code");
                out_region = out_region.trim().to_string();
                if out_region.chars().count() > 2 {
                    out_region = out_region[..2].to_string();
                }
                append_str(&mut outbound, &k.region, &out_region);
                append_str(
                    &mut outbound,
                    &k.as_number,
                    &format!("AS{}", main_stack_field(payload, "asn")),
                );
                let org = org_of(payload);
                append_str(&mut outbound, &k.org, &org);
                append_str(&mut outbound, &k.stack, &get_stack(payload));
                let ip = main_stack_field(payload, "ip");
                append_str(&mut outbound, &k.cluster, &ip);
                append_str(&mut outbound, &k.outbound_ip, &ip);
                let name = noderesult
                    .get("ProxyInfo")
                    .and_then(|p| p.get("Name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                append_str(&mut outbound, &k.outbound_node_name, name);
            }
        }
    }
    // 出口表的入口地址列 = 入口表的同名列（原版直接赋引用，此处复制）。
    let inbound_addresses = inbound.get(&k.inbound_address).cloned().unwrap_or_else(|| json!([]));
    outbound.insert(k.inbound_address.clone(), inbound_addresses);

    // ---- 出口排序：按入口地址编号 ----
    let out_keys: Vec<String> = outbound.keys().cloned().collect();
    let columns: Vec<Vec<Value>> = out_keys
        .iter()
        .map(|key| outbound.get(key).and_then(Value::as_array).cloned().unwrap_or_default())
        .collect();
    let rows = zip_columns(&columns);
    // 按入口地址（倒数第二列）降序排（原版 sorted(key=x[-2], reverse=True)）。
    let mut sorted_rows = rows.clone();
    sorted_rows.sort_by(|a, b| cmp_value_desc(&a[a.len() - 2], &b[b.len() - 2]));

    let mut sorted_data: Map<String, Value> = Map::new();
    for key in &out_keys {
        sorted_data.insert(key.clone(), json!([]));
    }
    for row in &sorted_rows {
        for (i, key) in out_keys.iter().enumerate() {
            append(&mut sorted_data, key, row[i].clone());
        }
    }

    // 入口编号：同一入口地址同一编号（原版 Counter 保序）。
    let address_list: Vec<String> = sorted_data
        .get(&k.inbound_address)
        .and_then(Value::as_array)
        .map(|list| list.iter().map(value_to_string).collect())
        .unwrap_or_default();
    let mut ct: Vec<(String, usize)> = Vec::new(); // 保序计数
    for addr in &address_list {
        if let Some(entry) = ct.iter_mut().find(|(a, _)| a == addr) {
            entry.1 += 1;
        } else {
            ct.push((addr.clone(), 1));
        }
    }
    let mut a: Vec<i64> = Vec::new();
    for (i, (_, _)) in ct.iter().enumerate() {
        for addr in &address_list {
            if ct.iter().position(|(c, _)| c == addr) == Some(i) {
                a.push(i as i64 + 1);
            }
        }
    }
    sorted_data.insert(k.entrance.clone(), json!(a));

    // 分入口排序（原版按 x[-3] 即出口 ip 列降序）。
    let mut sorted_rows2: Vec<Vec<Value>> = Vec::new();
    let mut slice_start = 0usize;
    for (_, count) in &ct {
        let slice = &sorted_rows[slice_start..slice_start + count];
        let mut new_s = slice.to_vec();
        new_s.sort_by(|a, b| cmp_value_desc(&a[a.len() - 3], &b[b.len() - 3]));
        sorted_rows2.extend(new_s);
        slice_start += count;
    }

    let mut sorted_data3: Map<String, Value> = Map::new();
    sorted_data3.insert(k.entrance.clone(), json!(a));
    for key in &out_keys {
        sorted_data3.insert(key.clone(), json!([]));
    }
    for row in &sorted_rows2 {
        for (i, key) in out_keys.iter().enumerate() {
            append(&mut sorted_data3, key, row[i].clone());
        }
    }
    let sorted_data = sorted_data3;

    // ---- 重设入口表 ----
    let inb = &inbound;
    let inb2: Vec<String> = inb
        .get(&k.inbound_address)
        .and_then(Value::as_array)
        .map(|list| list.iter().map(value_to_string).collect())
        .unwrap_or_default();
    let mut new_inbound: Map<String, Value> = Map::new();
    for col in [
        k.region.clone(),
        k.as_number.clone(),
        k.org.clone(),
        k.stack.clone(),
        k.cluster.clone(),
        k.inbound_ip_range.clone(),
        k.inbound_address.clone(),
        k.detail_region.clone(),
    ] {
        new_inbound.insert(col, json!([]));
    }
    for (addr, _) in &ct {
        if let Some(pos) = inb2.iter().position(|v| v == addr) {
            for col in new_inbound.keys().cloned().collect::<Vec<_>>() {
                let value = inb
                    .get(&col)
                    .and_then(Value::as_array)
                    .and_then(|list| list.get(pos).cloned())
                    .unwrap_or(Value::Null);
                append(&mut new_inbound, &col, value);
            }
        }
    }
    new_inbound.insert(
        k.outbound_count.clone(),
        Value::Array(ct.iter().map(|(_, c)| json!(c)).collect()),
    );
    new_inbound.insert(
        "_inbound_address".to_string(),
        Value::Array(ct.iter().map(|(addr, _)| Value::String(addr.clone())).collect()),
    );
    if !runtime.entrance.unwrap_or(false) {
        new_inbound.remove(&k.inbound_ip_range);
    }
    if !runtime.ipstack.unwrap_or(false) {
        new_inbound.remove(&k.stack);
    }
    let mut sorted_data = sorted_data;
    sorted_data.insert(
        "_inbound_address".to_string(),
        sorted_data
            .get(&k.inbound_address)
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    sorted_data.insert(
        "_cluster_ip".to_string(),
        sorted_data.get(&k.outbound_ip).cloned().unwrap_or_else(|| json!([])),
    );
    new_inbound.remove(&k.inbound_address);
    sorted_data.remove(&k.inbound_address);
    sorted_data.remove(&k.outbound_ip);

    let mut info1 = Map::new();
    info1.insert("inbound".to_string(), Value::Object(new_inbound));
    info1.insert("outbound".to_string(), Value::Object(sorted_data));
    info1
}

fn org_of(payload: &Map<String, Value>) -> String {
    let stack = payload.get("MainStack");
    let field = |name: &str| -> Option<String> {
        stack
            .and_then(|s| s.get(name))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    field("organization")
        .or_else(|| field("asn_organization"))
        .or_else(|| field("isp"))
        .unwrap_or_default()
}

fn payload_stack_len(payload: &Map<String, Value>, field: &str) -> usize {
    payload.get(field).and_then(Value::as_array).map(Vec::len).unwrap_or(0)
}

fn append_str(map: &mut Map<String, Value>, key: &str, value: &str) {
    append(map, key, Value::String(value.to_string()));
}

fn append_num(map: &mut Map<String, Value>, key: &str, value: i64) {
    append(map, key, json!(value));
}

fn append(map: &mut Map<String, Value>, key: &str, value: Value) {
    map.entry(key.to_string())
        .and_modify(|v| {
            if let Value::Array(list) = v {
                list.push(value.clone());
            }
        })
        .or_insert_with(|| Value::Array(vec![value]));
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn zip_columns(columns: &[Vec<Value>]) -> Vec<Vec<Value>> {
    let row_len = columns.first().map(Vec::len).unwrap_or(0);
    (0..row_len)
        .map(|i| columns.iter().map(|col| col[i].clone()).collect())
        .collect()
}

/// 降序排序键（原版 `reverse=True`）：数值优先，字符串退化为字典序反转。
/// 原版直接对 Python 值排序；这里等价转换为升序键。
/// Python `sorted(rows, key=lambda x: x[idx], reverse=True)` 的比较器。
///
/// 原版是**字符串降序**（例如入口地址 `"10.0.0.3" > "10.0.0.2" > "10.0.0.1"`）。
/// 旧实现用「反转字符串后升序」近似降序 —— 那只对**首字符**最重要的场景成立，
/// 这里把最后一个字符变成了最高位，结果等价于升序，整列顺序被倒过来。
fn cmp_value_desc(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
        }
        _ => value_to_string(b).cmp(&value_to_string(a)),
    }
}

// ---------------------------------------------------------------------------
// cleaning_geo_multi
// ---------------------------------------------------------------------------

/// 对应 `ResultCleaner.cleaning_geo_multi`：多个单后端 geo 结果 → 扁平表格。
pub fn cleaning_geo_multi(
    geo_results: &[Option<Map<String, Value>>],
    slave_names: &[String],
    keys: &ResultKeys,
) -> Map<String, Value> {
    let k = keys;
    let empty = |names: &[String]| {
        let mut out = Map::new();
        out.insert("inbound".to_string(), json!({}));
        out.insert("outbound".to_string(), json!({}));
        out.insert("_slave_names".to_string(), json!(names));
        out.insert("_topo_multi_flat".to_string(), json!(true));
        out
    };
    if geo_results.is_empty() || slave_names.is_empty() {
        return empty(slave_names);
    }
    let num_slaves = geo_results.len().min(slave_names.len());
    if num_slaves == 0 {
        return empty(&[]);
    }
    let geo_results = &geo_results[..num_slaves];
    let slave_names = &slave_names[..num_slaves];

    let region_key = &k.region;
    let as_key = &k.as_number;
    let org_key = &k.org;
    let stack_key = &k.stack;
    let cluster_key = &k.cluster;
    let inbound_ip_range_key = &k.inbound_ip_range;
    let detail_region_key = &k.detail_region;
    let outbound_count_key = &k.outbound_count;
    let entrance_key = &k.entrance;
    let backend_key = &k.backend;
    let node_name_key = &k.outbound_node_name;

    let mut inbound_rows: Vec<Map<String, Value>> = Vec::new();
    let mut outbound_rows: Vec<Map<String, Value>> = Vec::new();

    for (geo_res, slave_name) in geo_results.iter().zip(slave_names.iter()) {
        let Some(geo_res) = geo_res else {
            continue;
        };
        let Some(inbound) = geo_res.get("inbound").and_then(Value::as_object) else {
            continue;
        };
        let Some(outbound) = geo_res.get("outbound").and_then(Value::as_object) else {
            continue;
        };

        let inbound_addresses: Vec<String> = inbound
            .get("_inbound_address")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(value_to_string).collect())
            .unwrap_or_default();
        let inbound_count = first_list_len(inbound);
        for idx in 0..inbound_count {
            let mut entrance_raw = inbound_addresses.get(idx).cloned().unwrap_or_default();
            if !has_value_str(&entrance_raw) {
                entrance_raw = list_value_str(inbound, inbound_ip_range_key, idx);
            }
            if !has_value_str(&entrance_raw) {
                entrance_raw = format!("{}#{}", slave_name, idx + 1);
            }

            let mut row = Map::new();
            row.insert(entrance_key.clone(), json!(0));
            row.insert(backend_key.clone(), Value::String(slave_name.clone()));
            row.insert(region_key.clone(), list_value(inbound, region_key, idx));
            row.insert(as_key.clone(), list_value(inbound, as_key, idx));
            row.insert(org_key.clone(), list_value(inbound, org_key, idx));
            row.insert(cluster_key.clone(), list_value(inbound, cluster_key, idx));
            row.insert(outbound_count_key.clone(), list_value(inbound, outbound_count_key, idx));
            row.insert("_entrance_raw".to_string(), Value::String(entrance_raw));
            if inbound.contains_key(stack_key) {
                row.insert(stack_key.clone(), list_value(inbound, stack_key, idx));
            }
            if inbound.contains_key(inbound_ip_range_key) {
                row.insert(
                    inbound_ip_range_key.clone(),
                    list_value(inbound, inbound_ip_range_key, idx),
                );
            }
            if inbound.contains_key(detail_region_key) {
                row.insert(detail_region_key.clone(), list_value(inbound, detail_region_key, idx));
            }
            let source_id = stable_source_id(slave_name, "inbound", &row);
            row.insert("_source_id".to_string(), Value::String(source_id));
            inbound_rows.push(row);
        }

        let outbound_count = first_list_len(outbound);
        let outbound_inbound_addresses: Vec<String> = outbound
            .get("_inbound_address")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(value_to_string).collect())
            .unwrap_or_default();
        let outbound_cluster_ips: Vec<String> = outbound
            .get("_cluster_ip")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(value_to_string).collect())
            .unwrap_or_default();
        for idx in 0..outbound_count {
            let mut entrance_raw = outbound_inbound_addresses.get(idx).cloned().unwrap_or_default();
            let local_entrance = list_value(outbound, entrance_key, idx);
            let local_entrance_idx = value_to_string(&local_entrance).trim().parse::<usize>().unwrap_or(0);
            let local_has = value_to_string(&local_entrance).trim().parse::<usize>().is_ok();
            if !has_value_str(&entrance_raw)
                && local_has
                && local_entrance_idx >= 1
                && let Some(addr) = inbound_addresses.get(local_entrance_idx - 1)
            {
                entrance_raw = addr.clone();
            }
            if !has_value_str(&entrance_raw) {
                let fallback_suffix = if has_value(Some(&local_entrance)) {
                    value_to_string(&local_entrance)
                } else {
                    (idx + 1).to_string()
                };
                entrance_raw = format!("{}#{}", slave_name, fallback_suffix);
            }

            let mut cluster_ip = outbound_cluster_ips.get(idx).cloned().unwrap_or_default();
            if !has_value_str(&cluster_ip) {
                cluster_ip = value_to_string(&list_value(outbound, cluster_key, idx));
            }

            let mut row = Map::new();
            row.insert(entrance_key.clone(), json!(0));
            row.insert(backend_key.clone(), Value::String(slave_name.clone()));
            row.insert(region_key.clone(), list_value(outbound, region_key, idx));
            row.insert(as_key.clone(), list_value(outbound, as_key, idx));
            row.insert(org_key.clone(), list_value(outbound, org_key, idx));
            row.insert(cluster_key.clone(), json!(1));
            row.insert(node_name_key.clone(), list_value(outbound, node_name_key, idx));
            row.insert("_entrance_raw".to_string(), Value::String(entrance_raw));
            row.insert("_cluster_ip".to_string(), Value::String(cluster_ip));
            if outbound.contains_key(stack_key) {
                row.insert(stack_key.clone(), list_value(outbound, stack_key, idx));
            }
            let source_id = stable_source_id(slave_name, "outbound", &row);
            row.insert("_source_id".to_string(), Value::String(source_id));
            outbound_rows.push(row);
        }
    }

    if inbound_rows.is_empty() && outbound_rows.is_empty() {
        return empty(slave_names);
    }

    // 入口编号：对全部 `_entrance_raw` 规范排序后编号。
    let mut entrance_order: Vec<String> = inbound_rows
        .iter()
        .chain(outbound_rows.iter())
        .map(|row| value_to_string(row.get("_entrance_raw").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>();
    entrance_order.sort();
    entrance_order.dedup();
    entrance_order.sort_by_key(|a| canonical_sort_key(a));
    let entrance_map: HashMap<&str, i64> = entrance_order
        .iter()
        .enumerate()
        .map(|(idx, raw)| (raw.as_str(), idx as i64 + 1))
        .collect();

    for row in &mut inbound_rows {
        let raw = value_to_string(row.get("_entrance_raw").unwrap_or(&Value::Null));
        let mapped = entrance_map.get(raw.as_str()).copied().unwrap_or(0);
        row.insert(entrance_key.clone(), json!(mapped));
    }
    inbound_rows.sort_by(|a, b| {
        let a_entrance = a.get(entrance_key).and_then(Value::as_i64).unwrap_or(0);
        let b_entrance = b.get(entrance_key).and_then(Value::as_i64).unwrap_or(0);
        a_entrance
            .cmp(&b_entrance)
            .then_with(|| {
                value_to_string(a.get(backend_key).unwrap_or(&Value::Null))
                    .to_lowercase()
                    .cmp(&value_to_string(b.get(backend_key).unwrap_or(&Value::Null)).to_lowercase())
            })
            .then_with(|| {
                canonical_sort_key(&value_to_string(a.get("_entrance_raw").unwrap_or(&Value::Null))).cmp(
                    &canonical_sort_key(&value_to_string(b.get("_entrance_raw").unwrap_or(&Value::Null))),
                )
            })
            .then_with(|| {
                value_to_string(a.get("_source_id").unwrap_or(&Value::Null))
                    .cmp(&value_to_string(b.get("_source_id").unwrap_or(&Value::Null)))
            })
    });

    // 出口簇计数：(entrance_raw, backend, cluster_ip) → 成员集合。
    let mut cluster_members: HashMap<(String, String, String), std::collections::BTreeSet<String>> = HashMap::new();
    for row in &mut outbound_rows {
        let raw = value_to_string(row.get("_entrance_raw").unwrap_or(&Value::Null));
        let mapped = entrance_map.get(raw.as_str()).copied().unwrap_or(0);
        row.insert(entrance_key.clone(), json!(mapped));
        let cluster_ip = value_to_string(row.get("_cluster_ip").unwrap_or(&Value::Null));
        if !has_value_str(&cluster_ip) {
            continue;
        }
        let backend = value_to_string(row.get(backend_key).unwrap_or(&Value::Null));
        let member_key = (raw.clone(), backend, cluster_ip.clone());
        cluster_members
            .entry(member_key)
            .or_default()
            .insert(value_to_string(row.get(node_name_key).unwrap_or(&Value::Null)));
    }

    for row in outbound_rows.iter_mut() {
        let cluster_ip = value_to_string(row.get("_cluster_ip").unwrap_or(&Value::Null));
        let raw = value_to_string(row.get("_entrance_raw").unwrap_or(&Value::Null));
        let entrance = row.get(entrance_key).and_then(Value::as_i64).unwrap_or(0);
        let backend = value_to_string(row.get(backend_key).unwrap_or(&Value::Null));
        if has_value_str(&cluster_ip) {
            let member_key = (raw, backend.clone(), cluster_ip.clone());
            let count = cluster_members
                .get(&member_key)
                .map(std::collections::BTreeSet::len)
                .unwrap_or(0);
            row.insert(cluster_key.clone(), json!(count.max(1)));
            row.insert(
                "_cluster_merge_key".to_string(),
                Value::String(format!("{entrance}|{backend}|{cluster_ip}")),
            );
        } else {
            row.insert(cluster_key.clone(), json!(1));
            let source_id = value_to_string(row.get("_source_id").unwrap_or(&Value::Null));
            row.insert(
                "_cluster_merge_key".to_string(),
                Value::String(format!("{entrance}|{backend}|__row__{source_id}")),
            );
        }
    }

    outbound_rows.sort_by(|a, b| {
        let key = |row: &Map<String, Value>| -> (i64, String, String, (u8, i128, String), String) {
            (
                row.get(entrance_key).and_then(Value::as_i64).unwrap_or(0),
                value_to_string(row.get(node_name_key).unwrap_or(&Value::Null)).to_lowercase(),
                value_to_string(row.get(backend_key).unwrap_or(&Value::Null)).to_lowercase(),
                canonical_sort_key(&value_to_string(row.get("_cluster_ip").unwrap_or(&Value::Null))),
                value_to_string(row.get("_source_id").unwrap_or(&Value::Null)),
            )
        };
        key(a).cmp(&key(b))
    });

    let inbound_columns = build_columns(
        &inbound_rows,
        &[
            entrance_key,
            backend_key,
            region_key,
            as_key,
            org_key,
            stack_key,
            cluster_key,
            inbound_ip_range_key,
            detail_region_key,
            outbound_count_key,
        ],
        &["_entrance_raw"],
    );
    let mut outbound_columns = build_columns(
        &outbound_rows,
        &[
            entrance_key,
            backend_key,
            region_key,
            as_key,
            org_key,
            stack_key,
            cluster_key,
            node_name_key,
        ],
        &["_entrance_raw", "_cluster_ip", "_cluster_merge_key"],
    );
    outbound_columns.insert("_no_merge_cols".to_string(), json!([cluster_key]));

    let mut out = Map::new();
    out.insert("inbound".to_string(), Value::Object(inbound_columns));
    out.insert("outbound".to_string(), Value::Object(outbound_columns));
    out.insert("_slave_names".to_string(), json!(slave_names));
    out.insert("_topo_multi_flat".to_string(), json!(true));
    out
}

fn first_list_len(data: &Map<String, Value>) -> usize {
    for (key, value) in data {
        if key.starts_with('_') {
            continue;
        }
        if let Value::Array(list) = value {
            return list.len();
        }
    }
    0
}

fn list_value(data: &Map<String, Value>, key: &str, idx: usize) -> Value {
    match data.get(key) {
        Some(Value::Array(list)) if list.len() > idx => list[idx].clone(),
        _ => Value::String(String::new()),
    }
}

fn list_value_str(data: &Map<String, Value>, key: &str, idx: usize) -> String {
    value_to_string(&list_value(data, key, idx))
}

fn has_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(v) => has_value_str(&value_to_string(v)),
    }
}

fn has_value_str(value: &str) -> bool {
    let text = value.trim();
    !text.is_empty() && text != "-" && text != "N/A"
}

fn stable_source_id(backend: &str, category: &str, row: &Map<String, Value>) -> String {
    use sha1::{Digest, Sha1};
    let payload: Map<String, Value> = row
        .iter()
        .filter(|(key, _)| !key.starts_with('_'))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    // 对齐 Python json.dumps(sort_keys=True, ensure_ascii=False, default=str)。
    let mut keys: Vec<&String> = payload.keys().collect();
    keys.sort();
    let mut encoded = String::from("{");
    for (i, key) in keys.iter().enumerate() {
        if i > 0 {
            encoded.push(',');
        }
        encoded.push_str(&format!("\"{}\": {}", key, json_string(&payload[*key])));
    }
    encoded.push('}');
    let mut hasher = Sha1::new();
    hasher.update(encoded.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{backend}:{category}:{hex}")
}

fn json_string(value: &Value) -> String {
    match value {
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

/// 对应 `_canonical_sort_key`：IP 数值序，其余自然序。
fn canonical_sort_key(value: &str) -> (u8, i128, String) {
    let text = value.trim();
    if let Ok(addr) = text.parse::<std::net::IpAddr>() {
        return (0, ip_to_i128(addr), String::new());
    }
    (1, 0, text.to_lowercase())
}

fn ip_to_i128(addr: std::net::IpAddr) -> i128 {
    match addr {
        std::net::IpAddr::V4(v4) => u32::from(v4) as i128,
        std::net::IpAddr::V6(v6) => u128::from(v6) as i128,
    }
}

fn build_columns(rows: &[Map<String, Value>], ordered_keys: &[&str], hidden_keys: &[&str]) -> Map<String, Value> {
    let mut table = Map::new();
    for key in ordered_keys {
        if rows.iter().any(|row| row.contains_key(*key)) {
            table.insert(
                key.to_string(),
                Value::Array(
                    rows.iter()
                        .map(|row| row.get(*key).cloned().unwrap_or(Value::Null))
                        .collect(),
                ),
            );
        }
    }
    for key in hidden_keys {
        if rows.iter().any(|row| row.contains_key(*key)) {
            table.insert(
                key.to_string(),
                Value::Array(
                    rows.iter()
                        .map(|row| row.get(*key).cloned().unwrap_or(Value::Null))
                        .collect(),
                ),
            );
        }
    }
    table.insert("_topo_multi_flat".to_string(), json!(true));
    table
}
