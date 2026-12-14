//! Reads and updates nested YAML values by path.

use std::fmt;

use serde_yaml::{Mapping, Value};

/// Error encountered while resolving a YAML path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// Indicates malformed path syntax.
    #[error("{0}")]
    Syntax(String),
    /// Indicates a missing path component.
    #[error("{0}")]
    NotFound(String),
    /// Indicates a value incompatible with the requested operation.
    #[error("{0}")]
    InvalidDataType(String),
    /// Indicates that path validation failed.
    #[error("{0}")]
    Validation(String),
}

impl PathError {
    /// 供 Web API 映射 HTTP 状态码使用。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Syntax(_) => "path_syntax",
            Self::NotFound(_) => "path_not_found",
            Self::InvalidDataType(_) => "invalid_data_type",
            Self::Validation(_) => "validation",
        }
    }
}

type PathResult<T> = std::result::Result<T, PathError>;

/// A single step in a YAML path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathComponent {
    pub key: Option<String>,
    pub index: Option<usize>,
    pub is_array_access: bool,
}

impl fmt::Display for PathComponent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.key, self.index) {
            (Some(k), Some(i)) if self.is_array_access => write!(f, "{k}[{i}]"),
            (Some(k), _) => write!(f, "{k}"),
            (None, Some(i)) => write!(f, "[{i}]"),
            (None, None) => Ok(()),
        }
    }
}

/// Checks a path before traversal.
pub fn validate_path(path: &str) -> PathResult<Vec<PathComponent>> {
    if path.is_empty() {
        return Err(PathError::Syntax("Path must be a non-empty string".into()));
    }
    if !path.starts_with('$') {
        return Err(PathError::Syntax("Path must start with $".into()));
    }

    let mut rest = &path[1..];
    if rest.is_empty() {
        return Err(PathError::Syntax(format!("Invalid path syntax: {path}")));
    }

    let mut components = Vec::new();
    while !rest.is_empty() {
        let Some(after_dot) = rest.strip_prefix('.') else {
            return Err(PathError::Syntax(format!("Invalid path syntax: {path}")));
        };

        let key_len = ident_len(after_dot);
        if key_len == 0 {
            return Err(PathError::Syntax(format!("Invalid path syntax: {path}")));
        }
        let key = &after_dot[..key_len];
        let mut cursor = &after_dot[key_len..];

        // 可选索引：[digits]
        let mut index = None;
        let mut is_array_access = false;
        if let Some(bracket_rest) = cursor.strip_prefix('[') {
            let Some(close) = bracket_rest.find(']') else {
                return Err(PathError::Syntax(format!(
                    "Invalid array index in path component: {key}{cursor}"
                )));
            };
            let digits = &bracket_rest[..close];
            let Ok(parsed) = digits.parse::<usize>() else {
                return Err(PathError::Syntax(format!(
                    "Invalid array index in path component: {key}{cursor}"
                )));
            };
            index = Some(parsed);
            is_array_access = true;
            cursor = &bracket_rest[close + 1..];
        }

        components.push(PathComponent {
            key: Some(key.to_string()),
            index,
            is_array_access,
        });
        rest = cursor;
    }

    Ok(components)
}

/// 返回标识符前缀长度，规则同正则 `[a-zA-Z_][a-zA-Z0-9_-]*`。
fn ident_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let is_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
    let is_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    if !is_start(bytes[0]) {
        return 0;
    }
    let mut len = 1;
    while len < bytes.len() && is_cont(bytes[len]) {
        len += 1;
    }
    len
}

/// Traverses and modifies values in a YAML document.
#[derive(Debug, Clone)]
pub struct YamlPathHandler {
    data: Value,
}

impl YamlPathHandler {
    /// 根路径常量。
    pub const ROOT_PATH: &'static str = "$.";

    /// 从已反序列化的对象构造。
    pub fn from_value(data: Value) -> PathResult<Self> {
        if !matches!(data, Value::Mapping(_) | Value::Sequence(_)) {
            return Err(PathError::Validation(
                "Root YAML content must be a dictionary or list".into(),
            ));
        }
        Ok(Self { data })
    }

    /// 从 YAML 文本构造。
    pub fn from_yaml(content: &str) -> PathResult<Self> {
        let data: Value =
            serde_yaml::from_str(content).map_err(|e| PathError::Validation(format!("Invalid YAML content: {e}")))?;
        Self::from_value(data)
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut Value {
        &mut self.data
    }

    pub fn into_data(self) -> Value {
        self.data
    }

    /// 按路径读取。`$.` 返回根节点。
    pub fn get_value(&self, path: &str) -> PathResult<&Value> {
        if path == Self::ROOT_PATH {
            return Ok(&self.data);
        }
        let components = validate_path(path)?;
        self.traverse_read(&components)
    }

    /// 按路径写入。缺失的字典键会被创建。
    pub fn set_value(&mut self, path: &str, value: Value) -> PathResult<()> {
        let components = validate_path(path)?;
        let (last, parents) = components
            .split_last()
            .ok_or_else(|| PathError::Syntax("Path must be a non-empty string".into()))?;

        let mut current = &mut self.data;
        for (i, comp) in parents.iter().enumerate() {
            current = descend_mut(current, comp, i)?;
        }

        if last.is_array_access {
            let target = resolve_last_mut(current, last)?;
            let Value::Sequence(seq) = target else {
                return Err(PathError::InvalidDataType(format!(
                    "Expected list at final index {}",
                    last.index.unwrap_or(0)
                )));
            };
            let idx = last.index.unwrap_or(0);
            let slot = seq
                .get_mut(idx)
                .ok_or_else(|| PathError::NotFound(format!("List index out of range: {idx}")))?;
            *slot = value;
        } else {
            let Value::Mapping(map) = current else {
                return Err(PathError::InvalidDataType(format!(
                    "Expected dictionary at {}",
                    last.key.as_deref().unwrap_or("")
                )));
            };
            let key = last.key.as_deref().unwrap_or("").to_string();
            map.insert(Value::String(key), value);
        }
        Ok(())
    }

    /// 按路径删除。
    pub fn del_value(&mut self, path: &str) -> PathResult<()> {
        let components = validate_path(path)?;
        let (last, parents) = components
            .split_last()
            .ok_or_else(|| PathError::Syntax("Path must be a non-empty string".into()))?;

        let mut current = &mut self.data;
        for (i, comp) in parents.iter().enumerate() {
            current = descend_mut(current, comp, i)?;
        }

        if last.is_array_access {
            let target = resolve_last_mut(current, last)?;
            let Value::Sequence(seq) = target else {
                return Err(PathError::InvalidDataType(format!(
                    "Expected list at final index {}",
                    last.index.unwrap_or(0)
                )));
            };
            let idx = last.index.unwrap_or(0);
            if idx >= seq.len() {
                return Err(PathError::NotFound(format!("List index out of range: {idx}")));
            }
            seq.remove(idx);
        } else {
            let Value::Mapping(map) = current else {
                return Err(PathError::InvalidDataType(format!(
                    "Expected dictionary at {}",
                    last.key.as_deref().unwrap_or("")
                )));
            };
            let key = last.key.as_deref().unwrap_or("").to_string();
            if map.remove(Value::String(key.clone())).is_none() {
                return Err(PathError::NotFound(format!("Key not found: {key}")));
            }
        }
        Ok(())
    }

    fn traverse_read(&self, components: &[PathComponent]) -> PathResult<&Value> {
        let (last, parents) = components
            .split_last()
            .ok_or_else(|| PathError::Syntax("Path must be a non-empty string".into()))?;

        let mut current = &self.data;
        for (i, comp) in parents.iter().enumerate() {
            current = descend(current, comp, i)?;
        }

        if last.is_array_access {
            let target = if let Some(key) = &last.key {
                match current {
                    Value::Mapping(map) => map
                        .get(Value::String(key.clone()))
                        .ok_or_else(|| PathError::NotFound(format!("Key not found: {key}")))?,
                    _ => {
                        return Err(PathError::InvalidDataType(format!("Expected dictionary at {key}")));
                    }
                }
            } else {
                current
            };
            let Value::Sequence(seq) = target else {
                return Err(PathError::InvalidDataType(format!(
                    "Expected list at final index {}",
                    last.index.unwrap_or(0)
                )));
            };
            let idx = last.index.unwrap_or(0);
            seq.get(idx)
                .ok_or_else(|| PathError::NotFound(format!("List index out of range: {idx}")))
        } else {
            let key = last.key.as_deref().unwrap_or("");
            match current {
                Value::Mapping(map) => map
                    .get(Value::String(key.to_string()))
                    .ok_or_else(|| PathError::NotFound(format!("Key not found: {key}"))),
                _ => Err(PathError::InvalidDataType(format!("Expected dictionary at {key}"))),
            }
        }
    }

    /// Lists the paths available in the document.
    pub fn get_all_paths(&self, prefix: &str) -> Vec<String> {
        let mut paths = Vec::new();
        walk(&self.data, prefix, &mut paths);
        paths
    }

    /// Serializes the current document as YAML.
    pub fn to_yaml(&self) -> PathResult<String> {
        serde_yaml::to_string(&self.data)
            .map_err(|e| PathError::Validation(format!("Failed to convert data to YAML: {e}")))
    }
}

fn descend<'a>(value: &'a Value, comp: &PathComponent, idx: usize) -> PathResult<&'a Value> {
    if comp.is_array_access {
        let mut cur = value;
        if let Some(key) = &comp.key {
            cur = match cur {
                Value::Mapping(map) => map
                    .get(Value::String(key.clone()))
                    .ok_or_else(|| PathError::NotFound(format!("Invalid path at component {idx}")))?,
                _ => {
                    return Err(PathError::InvalidDataType(format!("Expected dictionary at {key}")));
                }
            };
        }
        let Value::Sequence(seq) = cur else {
            return Err(PathError::InvalidDataType(format!(
                "Expected list at index {}",
                comp.index.unwrap_or(0)
            )));
        };
        let i = comp.index.unwrap_or(0);
        seq.get(i)
            .ok_or_else(|| PathError::NotFound(format!("List index out of range: {i}")))
    } else {
        let key = comp.key.as_deref().unwrap_or("");
        match value {
            Value::Mapping(map) => map
                .get(Value::String(key.to_string()))
                .ok_or_else(|| PathError::NotFound(format!("Key not found: {key}"))),
            _ => Err(PathError::InvalidDataType(format!("Expected dictionary at {key}"))),
        }
    }
}

fn descend_mut<'a>(value: &'a mut Value, comp: &PathComponent, idx: usize) -> PathResult<&'a mut Value> {
    if comp.is_array_access {
        let mut cur = value;
        if let Some(key) = &comp.key {
            cur = match cur {
                Value::Mapping(map) => map
                    .get_mut(Value::String(key.clone()))
                    .ok_or_else(|| PathError::NotFound(format!("Invalid path at component {idx}")))?,
                _ => {
                    return Err(PathError::InvalidDataType(format!("Expected dictionary at {key}")));
                }
            };
        }
        let Value::Sequence(seq) = cur else {
            return Err(PathError::InvalidDataType(format!(
                "Expected list at index {}",
                comp.index.unwrap_or(0)
            )));
        };
        let i = comp.index.unwrap_or(0);
        if i >= seq.len() {
            return Err(PathError::NotFound(format!("List index out of range: {i}")));
        }
        Ok(&mut seq[i])
    } else {
        let key = comp.key.as_deref().unwrap_or("").to_string();
        match value {
            Value::Mapping(map) => {
                if !map.contains_key(Value::String(key.clone())) {
                    return Err(PathError::NotFound(format!("Key not found: {key}")));
                }
                Ok(map
                    .get_mut(Value::String(key))
                    .unwrap_or_else(|| unreachable!("已确认存在")))
            }
            _ => Err(PathError::InvalidDataType(format!("Expected dictionary at {key}"))),
        }
    }
}

/// Resolves the final path component for an update.
fn resolve_last_mut<'a>(current: &'a mut Value, comp: &PathComponent) -> PathResult<&'a mut Value> {
    match &comp.key {
        Some(key) => match current {
            Value::Mapping(map) => map
                .get_mut(Value::String(key.clone()))
                .ok_or_else(|| PathError::NotFound(format!("Key not found: {key}"))),
            _ => Err(PathError::InvalidDataType(format!("Expected dictionary at {key}"))),
        },
        None => Ok(current),
    }
}

fn walk(data: &Value, current_path: &str, out: &mut Vec<String>) {
    match data {
        Value::Mapping(map) => {
            for (k, v) in map {
                let Value::String(key) = k else {
                    continue; // Skip non-string keys.
                };
                let new_path = if current_path == "$" {
                    format!("$.{key}")
                } else {
                    format!("{current_path}.{key}")
                };
                out.push(new_path.clone());
                walk(v, &new_path, out);
            }
        }
        Value::Sequence(seq) => {
            for (i, v) in seq.iter().enumerate() {
                let new_path = format!("{current_path}[{i}]");
                out.push(new_path.clone());
                walk(v, &new_path, out);
            }
        }
        _ => {}
    }
}

/// 便于测试与调试：把 `Mapping` 转成普通 `BTreeMap` 视图。
pub fn mapping_keys(map: &Mapping) -> Vec<String> {
    map.keys()
        .filter_map(|k| match k {
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler(yaml: &str) -> YamlPathHandler {
        YamlPathHandler::from_yaml(yaml).unwrap_or_else(|e| panic!("fixture 必须可解析: {e}"))
    }

    #[test]
    fn validate_accepts_expected_forms() {
        assert_eq!(validate_path("$.a").map(|c| c.len()), Ok(1));
        assert_eq!(validate_path("$.a.b").map(|c| c.len()), Ok(2));
        assert_eq!(validate_path("$.a[0]").map(|c| c.len()), Ok(1));
        assert_eq!(validate_path("$.a[0].b[12]").map(|c| c.len()), Ok(2));
        assert_eq!(validate_path("$.a-b_c.d").map(|c| c.len()), Ok(2));
    }

    #[test]
    fn validate_rejects_bad_forms() {
        assert!(matches!(validate_path(""), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("a.b"), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("$"), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("$[0]"), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("$.0a"), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("$.a[0"), Err(PathError::Syntax(_))));
        assert!(matches!(validate_path("$.a[]"), Err(PathError::Syntax(_))));
    }

    #[test]
    fn root_path_returns_whole_document() {
        let h = handler("a: 1\n");
        assert!(h.get_value("$.").is_ok());
    }

    #[test]
    fn get_missing_key_is_not_found() {
        let h = handler("a: 1\n");
        assert!(matches!(h.get_value("$.b"), Err(PathError::NotFound(_))));
    }

    #[test]
    fn set_creates_missing_dict_key() {
        let mut h = handler("a: 1\n");
        h.set_value("$.b", Value::from(2)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(h.get_value("$.b").ok(), Some(&Value::from(2)));
    }

    #[test]
    fn set_out_of_range_index_errors() {
        let mut h = handler("a:\n  - 1\n");
        assert!(matches!(
            h.set_value("$.a[3]", Value::from(9)),
            Err(PathError::NotFound(_))
        ));
    }

    #[test]
    fn set_and_del_list_element() {
        let mut h = handler("a:\n  - 1\n  - 2\n");
        h.set_value("$.a[1]", Value::from(9)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(h.get_value("$.a[1]").ok(), Some(&Value::from(9)));
        h.del_value("$.a[0]").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(h.get_value("$.a[0]").ok(), Some(&Value::from(9)));
    }

    #[test]
    fn del_missing_key_is_not_found() {
        let mut h = handler("a: 1\n");
        assert!(matches!(h.del_value("$.b"), Err(PathError::NotFound(_))));
    }

    #[test]
    fn type_mismatch_is_invalid_data_type() {
        let h = handler("a: 1\n");
        assert!(matches!(h.get_value("$.a.b"), Err(PathError::InvalidDataType(_))));
    }

    #[test]
    fn all_paths_are_preorder() {
        let h = handler("a:\n  b: 1\nc:\n  - x\n");
        assert_eq!(h.get_all_paths("$"), vec!["$.a", "$.a.b", "$.c", "$.c[0]"]);
    }

    #[test]
    fn round_trip_keeps_data() {
        let h = handler("a: 1\nb:\n  - x\n");
        let text = h.to_yaml().unwrap_or_else(|e| panic!("{e}"));
        let again = handler(&text);
        assert_eq!(again.get_all_paths("$"), h.get_all_paths("$"));
    }
}
