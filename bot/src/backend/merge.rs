//! Combines backend results in reference node order.

#![allow(non_snake_case)]

use serde_json::{Map, Value, json};

use super::super::miaospeed::results::{ResultKeys, STYLE_KEY};
use super::super::miaospeed::task_types::TaskResult;
use super::geo::{cleaning_geo_multi, normalize_proxy_type};

/// Returns the metric at a row and column or an empty string if missing.
fn metric_cell(result: &TaskResult, column: &str, row: usize) -> Value {
    result
        .data
        .get(column)
        .and_then(Value::as_array)
        .and_then(|values| values.get(row))
        .cloned()
        .unwrap_or(Value::String(String::new()))
}

/// Extracts the normalized background style for a result cell.
fn style_cell(result: &TaskResult, column: &str, row: usize) -> Value {
    let Some(styles) = result.data.get(STYLE_KEY).and_then(Value::as_object) else {
        return json!({});
    };
    let Some(column_styles) = styles.get(column).and_then(Value::as_array) else {
        return json!({});
    };
    let Some(style) = column_styles.get(row).and_then(Value::as_object) else {
        return json!({});
    };
    let background = style
        .get("bg")
        .and_then(Value::as_str)
        .and_then(super::super::miaospeed::results::normalize_color);
    match background {
        Some(bg) => json!({ "bg": bg }),
        None => json!({}),
    }
}

/// Matches duplicate node names by occurrence in the reference list.
fn aligned_rows(result: &TaskResult, reference_names: &[String], node_key: &str) -> Vec<Option<usize>> {
    let Some(result_names) = result.data.get(node_key).and_then(Value::as_array) else {
        return vec![None; reference_names.len()];
    };
    let mut positions: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    for (index, name) in result_names.iter().enumerate() {
        positions.entry(value_to_string(name)).or_default().push(index);
    }
    let mut occurrences: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    reference_names
        .iter()
        .map(|name| {
            let occurrence = occurrences.entry(name.clone()).or_insert(0);
            let occ = *occurrence;
            *occurrence += 1;
            let candidates = positions.get(name).cloned().unwrap_or_default();
            if occ < candidates.len() {
                Some(candidates[occ])
            } else {
                None
            }
        })
        .collect()
}

/// Computes the time span from the earliest start to the latest finish.
fn task_timing(results: &[TaskResult]) -> (f64, f64, f64) {
    let starts: Vec<f64> = results.iter().map(|r| r.startTime).filter(|t| *t != 0.0).collect();
    let ends: Vec<f64> = results.iter().map(|r| r.endTime).filter(|t| *t != 0.0).collect();
    if starts.is_empty() || ends.is_empty() {
        let now = super::super::miaospeed::task_types::now_secs();
        return (now, now, 0.0);
    }
    let start = starts.iter().cloned().fold(f64::INFINITY, f64::min);
    let end = ends.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    (start, end, (end - start).max(0.0))
}

/// Combines metrics and styles from multiple backends.
#[derive(Debug)]
pub struct BackendResultMerger {
    pub keys: ResultKeys,
}

impl BackendResultMerger {
    /// Groups each node's metric values by backend in reference node order.
    // 行/列双下标是转置遍历（row 索引 aligned 的第二维），迭代器写法反而更绕。
    #[allow(clippy::needless_range_loop)]
    pub fn merge(
        &self,
        results: &[TaskResult],
        slave_names: &[String],
        reference_nodes: Option<&[Value]>,
    ) -> TaskResult {
        let k = &self.keys;
        let node_key = &k.node_name;
        let type_key = &k.r#type;
        let reference_nodes: Vec<Value> = reference_nodes.unwrap_or(&[]).to_vec();
        let valid_data: Vec<&TaskResult> = results.iter().collect();

        // 模板：节点数最多的一个结果（dict 插入序决定绘图列序）。
        let template = valid_data
            .iter()
            .max_by_key(|result| {
                result
                    .data
                    .get(node_key)
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0)
            })
            .copied();
        let template_count = template
            .and_then(|t| t.data.get(node_key))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);

        let (node_names, fallback_types): (Vec<String>, Vec<String>) = if !reference_nodes.is_empty() {
            (
                reference_nodes
                    .iter()
                    .map(|n| n.get("name").map(value_to_string).unwrap_or_else(|| "N/A".to_string()))
                    .collect(),
                reference_nodes
                    .iter()
                    .map(|n| normalize_proxy_type(n.get("type").unwrap_or(&Value::String("N/A".to_string()))))
                    .collect(),
            )
        } else if template_count > 0 {
            let names = template
                .and_then(|t| t.data.get(node_key))
                .and_then(Value::as_array)
                .map(|list| list.iter().map(value_to_string).collect())
                .unwrap_or_default();
            let types = template
                .and_then(|t| t.data.get(type_key))
                .and_then(Value::as_array)
                .map(|list| list.iter().map(value_to_string).collect())
                .unwrap_or_else(|| vec!["N/A".to_string(); template_count]);
            (names, types)
        } else {
            return self.empty_or_error_result(results, slave_names);
        };

        let node_count = node_names.len();
        let aligned: Vec<Vec<Option<usize>>> = results
            .iter()
            .map(|result| aligned_rows(result, &node_names, node_key))
            .collect();

        // reference_nodes 只决定行序；展示类型取第一个非空后端的归一化类型。
        let mut node_types: Vec<String> = Vec::with_capacity(node_count);
        for row in 0..node_count {
            let mut node_type: Option<String> = None;
            for (result_idx, result) in valid_data.iter().enumerate() {
                let result_row = aligned[result_idx][row];
                let types = result.data.get(type_key).and_then(Value::as_array);
                if let (Some(result_row), Some(types)) = (result_row, types)
                    && result_row < types.len()
                {
                    let raw = value_to_string(&types[result_row]);
                    if !raw.is_empty() {
                        node_type = Some(normalize_proxy_type(&Value::String(raw)));
                        break;
                    }
                }
            }
            let node_type =
                node_type.unwrap_or_else(|| fallback_types.get(row).cloned().unwrap_or_else(|| "N/A".to_string()));
            node_types.push(node_type);
        }

        let mut merged_data: Map<String, Value> = Map::new();
        merged_data.insert(node_key.clone(), json!(node_names));
        merged_data.insert(type_key.clone(), json!(node_types));

        // 模板里的非列表标量元数据（原样深拷贝）。
        if let Some(template) = template {
            for (key, value) in &template.data {
                if key != node_key && key != type_key && key != STYLE_KEY && !value.is_array() {
                    merged_data.insert(key.clone(), value.clone());
                }
            }
        }

        // Preserve the order in which metric columns first appear.
        let mut metric_columns: Vec<String> = Vec::new();
        let mut seen_metric: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut style_columns: Vec<String> = Vec::new();
        let mut seen_style: std::collections::HashSet<String> = std::collections::HashSet::new();
        for result in &valid_data {
            for (key, value) in &result.data {
                if key != node_key
                    && key != type_key
                    && key != STYLE_KEY
                    && value.is_array()
                    && !seen_metric.contains(key)
                {
                    seen_metric.insert(key.clone());
                    metric_columns.push(key.clone());
                }
            }
            if let Some(styles) = result.data.get(STYLE_KEY).and_then(Value::as_object) {
                for column in styles.keys() {
                    if !seen_style.contains(column) {
                        seen_style.insert(column.clone());
                        style_columns.push(column.clone());
                    }
                }
            }
        }

        for column in &metric_columns {
            let mut merged_column: Vec<Value> = Vec::with_capacity(node_count);
            for row in 0..node_count {
                let mut row_cells: Vec<Value> = Vec::with_capacity(results.len());
                for (result_idx, result) in results.iter().enumerate() {
                    let cell = match aligned[result_idx][row] {
                        Some(result_row) => metric_cell(result, column, result_row),
                        None => Value::String(String::new()),
                    };
                    row_cells.push(cell);
                }
                merged_column.push(Value::Array(row_cells));
            }
            merged_data.insert(column.clone(), Value::Array(merged_column));
        }

        if !style_columns.is_empty() {
            let mut merged_styles: Map<String, Value> = Map::new();
            for column in &style_columns {
                let mut merged_column: Vec<Value> = Vec::with_capacity(node_count);
                for row in 0..node_count {
                    let mut row_cells: Vec<Value> = Vec::with_capacity(results.len());
                    for (result_idx, result) in results.iter().enumerate() {
                        let cell = match aligned[result_idx][row] {
                            Some(result_row) => style_cell(result, column, result_row),
                            None => json!({}),
                        };
                        row_cells.push(cell);
                    }
                    merged_column.push(Value::Array(row_cells));
                }
                merged_styles.insert(column.clone(), Value::Array(merged_column));
            }
            merged_data.insert(STYLE_KEY.to_string(), Value::Object(merged_styles));
        }

        self.merge_scalar_metadata(&mut merged_data, results, slave_names);
        let (startTime, endTime, timeUsed) = task_timing(results);
        TaskResult {
            data: merged_data,
            error: None,
            startTime,
            endTime,
            timeUsed,
        }
    }

    /// Builds a fallback result when no usable rows are available.
    fn empty_or_error_result(&self, results: &[TaskResult], slave_names: &[String]) -> TaskResult {
        let mut data = Map::new();
        data.insert("version".to_string(), Value::String("Multi-Client".to_string()));
        data.insert("_slave_names".to_string(), json!(slave_names));
        let errors: Vec<String> = results
            .iter()
            .filter_map(|result| {
                result
                    .data
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|e| !e.is_empty())
                    .map(str::to_string)
            })
            .collect();
        if !errors.is_empty() {
            data.insert("error".to_string(), Value::String(errors.join("\n")));
        }
        let (startTime, endTime, timeUsed) = task_timing(results);
        TaskResult {
            data,
            error: None,
            startTime,
            endTime,
            timeUsed,
        }
    }

    /// Combines scalar metadata from backend results.
    fn merge_scalar_metadata(
        &self,
        merged_data: &mut Map<String, Value>,
        results: &[TaskResult],
        slave_names: &[String],
    ) {
        let traffic_key = &self.keys.traffic_used;
        let mut total_traffic = 0.0f64;
        let mut has_traffic = false;
        let mut versions: Vec<String> = Vec::new();
        for result in results {
            match result.data.get(traffic_key) {
                Some(Value::Number(n)) => {
                    if let Some(v) = n.as_f64() {
                        total_traffic += v;
                        has_traffic = true;
                    }
                }
                Some(Value::String(s)) => {
                    if let Ok(v) = s.trim().parse::<f64>() {
                        total_traffic += v;
                        has_traffic = true;
                    }
                }
                _ => {}
            }
            if let Some(version) = result.data.get("version").filter(|v| !v.is_null()) {
                versions.push(value_to_string(version));
            }
        }
        if has_traffic {
            merged_data.insert(
                traffic_key.clone(),
                if total_traffic.fract() == 0.0 {
                    json!(total_traffic as i64)
                } else {
                    json!(total_traffic)
                },
            );
        }
        merged_data.insert("version".to_string(), Value::String("Multi-Client".to_string()));
        merged_data.insert("_backend_versions".to_string(), json!(versions));
        merged_data.insert("_slave_names".to_string(), json!(slave_names));
    }
}

/// Merges backend topology data into a single report.
pub fn merge_geo_results(
    results: &[TaskResult],
    slave_names: &[String],
    download_threads: i64,
    keys: &ResultKeys,
) -> TaskResult {
    let k = keys;
    let geo_data: Vec<Option<Map<String, Value>>> = results
        .iter()
        .map(|result| {
            if result.data.get("error").is_some_and(|e| !e.is_null()) {
                None
            } else {
                Some(result.data.clone())
            }
        })
        .collect();
    let mut merged = cleaning_geo_multi(&geo_data, slave_names, k);
    merged.insert(k.thread.clone(), json!(download_threads));
    merged.insert(
        "version".to_string(),
        Value::String(if k.mutil_backend.is_empty() {
            "集群后端".to_string()
        } else {
            k.mutil_backend.clone()
        }),
    );
    let (startTime, endTime, timeUsed) = task_timing(results);
    TaskResult {
        data: merged,
        error: None,
        startTime,
        endTime,
        timeUsed,
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn keys() -> ResultKeys {
        ResultKeys::from_pack(&crate::state::builtin_language())
    }

    fn make_result(names: &[&str], types: &[&str], delay: &[i64]) -> TaskResult {
        let mut data = Map::new();
        data.insert("节点名称".to_string(), json!(names));
        data.insert("类型".to_string(), json!(types));
        data.insert("HTTP延迟".to_string(), json!(delay));
        TaskResult {
            data,
            ..Default::default()
        }
    }

    #[test]
    fn merge_preserves_reference_order_and_aligns_rows() {
        let k = keys();
        let a = make_result(&["n1", "n2"], &["ss", "vmess"], &[100, 200]);
        let b = make_result(&["n2", "n1"], &["vmess", "ss"], &[300, 400]);
        let merger = BackendResultMerger { keys: k };
        let reference = vec![
            json!({"name": "n1", "type": "ss"}),
            json!({"name": "n2", "type": "vmess"}),
        ];
        let merged = merger.merge(&[a, b], &["A".into(), "B".into()], Some(&reference));
        assert_eq!(
            merged.data.get("节点名称").and_then(Value::as_array).map(Vec::len),
            Some(2)
        );
        // 行序 = 参考序：n1 行 = [A 的 100, B 的 400]
        let delay = merged
            .data
            .get("HTTP延迟")
            .and_then(Value::as_array)
            .expect("列存在")
            .clone();
        let row0 = delay[0].as_array().expect("行内数组").clone();
        assert_eq!(row0, vec![json!(100), json!(400)]);
        let row1 = delay[1].as_array().expect("行内数组").clone();
        assert_eq!(row1, vec![json!(200), json!(300)]);
        let types = merged
            .data
            .get("类型")
            .and_then(Value::as_array)
            .expect("类型列")
            .clone();
        assert_eq!(types, vec![json!("Shadowsocks"), json!("Vmess")]);
        assert_eq!(merged.data.get("version").and_then(Value::as_str), Some("Multi-Client"));
    }

    #[test]
    fn merge_error_only_results_collect_errors() {
        let k = keys();
        let merger = BackendResultMerger { keys: k };
        let a = TaskResult::error_result("后端 A 失败");
        let b = TaskResult::error_result("后端 B 失败");
        let merged = merger.merge(&[a, b], &["A".into(), "B".into()], None);
        assert_eq!(
            merged.data.get("error").and_then(Value::as_str),
            Some("后端 A 失败\n后端 B 失败")
        );
        assert_eq!(
            merged.data.get("_slave_names").and_then(Value::as_array).map(Vec::len),
            Some(2)
        );
    }

    #[test]
    fn merge_scalar_traffic_sums() {
        let k = keys();
        let mut a = make_result(&["n1"], &["ss"], &[1]);
        a.data.insert("消耗流量".to_string(), json!(10.5));
        a.data.insert("version".to_string(), json!("1.0"));
        let mut b = make_result(&["n1"], &["ss"], &[2]);
        b.data.insert("消耗流量".to_string(), json!("31.5"));
        b.data.insert("version".to_string(), json!("2.0"));
        let merger = BackendResultMerger { keys: k };
        let merged = merger.merge(&[a, b], &["A".into(), "B".into()], None);
        assert_eq!(
            merged.data.get("消耗流量"),
            Some(&json!(42)),
            "整数值收敛为 int（原版 is_integer 语义）"
        );
        let versions = merged
            .data
            .get("_backend_versions")
            .and_then(Value::as_array)
            .expect("versions")
            .clone();
        assert_eq!(versions.len(), 2);
    }

    #[test]
    fn normalize_proxy_type_matches_python() {
        assert_eq!(normalize_proxy_type(&json!("ss")), "Shadowsocks");
        assert_eq!(normalize_proxy_type(&json!("shadowsocksr")), "ShadowsocksR");
        assert_eq!(normalize_proxy_type(&json!("tuic")), "TUIC");
        assert_eq!(normalize_proxy_type(&json!("vless")), "VLESS");
        assert_eq!(normalize_proxy_type(&json!("http")), "HTTP");
        assert_eq!(normalize_proxy_type(&json!("socks5")), "SOCKS5");
        assert_eq!(normalize_proxy_type(&json!("anytls")), "AnyTLS");
        assert_eq!(normalize_proxy_type(&json!("vmess")), "Vmess");
        assert_eq!(normalize_proxy_type(&Value::Null), "");
    }
}
