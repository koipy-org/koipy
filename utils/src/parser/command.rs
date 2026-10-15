//! 命令解析与值类型推断，对应 Python 的 `CommandParser` / `YAMLCommandExecutor`。

use serde_yaml::Value;

use super::yaml_path::{PathError, YamlPathHandler};

/// 值类型枚举，对应 Python 的 `ValueType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    String,
    Integer,
    Float,
    Boolean,
    Null,
    List,
    Dict,
    Datetime,
}

impl ValueType {
    /// 与原版 `__str__` 一致的展示文本（会出现在 `/get` 的回复里）。
    pub fn as_display(&self) -> &'static str {
        match self {
            Self::String => "string (str)",
            Self::Integer => "integer (int)",
            Self::Float => "float",
            Self::Boolean => "boolean (bool)",
            Self::Null => "null (None)",
            Self::List => "list",
            Self::Dict => "dict",
            Self::Datetime => "datetime",
        }
    }
}

/// 检测值类型。注意 `bool` 必须先于整数判断（原版也是这个顺序）。
pub fn detect_type(value: &Value) -> ValueType {
    match value {
        Value::Null => ValueType::Null,
        Value::Bool(_) => ValueType::Boolean,
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                ValueType::Integer
            } else {
                ValueType::Float
            }
        }
        Value::String(s) => {
            if parse_datetime(s).is_some() {
                ValueType::Datetime
            } else {
                ValueType::String
            }
        }
        Value::Sequence(_) => ValueType::List,
        Value::Mapping(_) => ValueType::Dict,
        Value::Tagged(_) => ValueType::String,
    }
}

/// 原版的日期时间格式清单。
const DATETIME_FORMATS: &[&str] = &["%Y-%m-%d %H:%M:%S", "%Y-%m-%d", "%Y/%m/%d %H:%M:%S", "%Y/%m/%d"];

/// 按原版格式清单解析日期时间。
pub fn parse_datetime(text: &str) -> Option<chrono::NaiveDateTime> {
    use chrono::NaiveDateTime;
    for fmt in DATETIME_FORMATS {
        let owned;
        let pattern: &str = if fmt.contains("%H") {
            fmt
        } else {
            owned = format!("{fmt} 00:00:00");
            &owned
        };
        if let Ok(dt) = NaiveDateTime::parse_from_str(text, pattern) {
            return Some(dt);
        }
    }
    None
}

/// 推断并解析值的类型，对应 `CommandParser.infer_and_parse_value`。
///
/// 与 Python 的差异：原版用 `ast.literal_eval` + `json.loads` 两级尝试，
/// Rust 侧合并为「JSON 解析 + Python 字面量（True/False/None）」两级，
/// 覆盖到相同的输入集合。该差异记录在 `docs/compat/approved-differences.md`。
pub fn infer_and_parse_value(raw: &str) -> Value {
    let text = raw.trim();

    // 引号包裹：先试日期时间，再退回字符串
    let quoted = (text.starts_with('\'') && text.ends_with('\'') && text.len() >= 2)
        || (text.starts_with('"') && text.ends_with('"') && text.len() >= 2);
    if quoted {
        let inner = &text[1..text.len() - 1];
        if parse_datetime(inner).is_some() {
            return Value::String(inner.to_string());
        }
        return Value::String(inner.to_string());
    }

    // 特殊值（大小写不敏感）
    match text.to_ascii_lowercase().as_str() {
        "null" => return Value::Null,
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }

    // Python 字面量的大小写形式
    match text {
        "True" => return Value::Bool(true),
        "False" => return Value::Bool(false),
        "None" => return Value::Null,
        _ => {}
    }

    // JSON 字面量（数组、对象、数字、布尔、null）
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
        && let Ok(y) = serde_yaml::to_value(&v)
    {
        return y;
    }

    // 数字
    if text.bytes().all(|b| b.is_ascii_digit())
        && !text.is_empty()
        && let Ok(i) = text.parse::<i64>()
    {
        return Value::from(i);
    }
    if let Ok(f) = text.parse::<f64>() {
        return Value::from(f);
    }

    Value::String(text.to_string())
}

/// 解析结果：`(操作, 路径, 值)`。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    pub operation: String,
    pub path: String,
    pub value: Value,
}

/// 解析 `/cmd path [value]`，对应 `CommandParser.parse_command`。
///
/// 原版用两条正则（带值 / 不带值）。这里手写切分，语义一致：
/// 第一段是命令名，第二段是路径，其余全部（含空白与换行）作为值。
pub fn parse_command(command: &str) -> Result<ParsedCommand, String> {
    let text = command.trim();
    let Some(rest) = text.strip_prefix('/') else {
        return Err("Invalid command format. Expected: /command path <value>".into());
    };

    let mut parts = rest.splitn(3, char::is_whitespace);
    let operation = parts.next().unwrap_or_default();
    if operation.is_empty() || !operation.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err("Invalid command format. Expected: /command path <value>".into());
    }

    let Some(path_raw) = parts.next().filter(|p| !p.is_empty()) else {
        return Err("Invalid command format. Expected: /command path <value>".into());
    };

    match parts.next() {
        Some(value_str) => Ok(ParsedCommand {
            operation: operation.to_string(),
            path: path_raw.to_string(),
            value: infer_and_parse_value(value_str),
        }),
        None => Ok(ParsedCommand {
            operation: operation.to_string(),
            path: path_raw.to_string(),
            value: Value::Null,
        }),
    }
}

/// 规范化路径：确保以 `$` 开头，对应 `_normalize_path`。
pub fn normalize_path(path: &str) -> String {
    if path.starts_with('$') {
        path.to_string()
    } else {
        format!("$.{path}")
    }
}

/// YAML 命令执行器，对应 `YAMLCommandExecutor.execute`。
#[derive(Debug)]
pub struct YamlCommandExecutor<'a> {
    handler: &'a mut YamlPathHandler,
}

impl<'a> YamlCommandExecutor<'a> {
    pub fn new(handler: &'a mut YamlPathHandler) -> Self {
        Self { handler }
    }

    /// 返回 `(是否成功, 消息, 结果)`。
    pub fn execute(&mut self, command: &str) -> (bool, String, Option<Value>) {
        let parsed = match parse_command(command) {
            Ok(p) => p,
            Err(e) => return (false, format!("Error executing command: {e}"), None),
        };
        let path = normalize_path(&parsed.path);

        match parsed.operation.to_ascii_lowercase().as_str() {
            "set" => match self.handler.set_value(&path, parsed.value) {
                Ok(()) => (true, "Successfully set value".into(), None),
                Err(e) => (false, format!("Error executing command: {e}"), None),
            },
            "get" => match self.handler.get_value(&path) {
                Ok(v) => (true, "Successfully got value".into(), Some(v.clone())),
                Err(e) => (false, format!("Error executing command: {e}"), None),
            },
            "del" => match self.handler.del_value(&path) {
                Ok(()) => (true, "Successfully deleted value".into(), None),
                Err(e) => (false, format!("Error executing command: {e}"), None),
            },
            other => (false, format!("Unknown operation: {other}"), None),
        }
    }
}

/// 把 `PathError` 转成原版风格的错误文本。
pub fn path_error_message(err: &PathError) -> String {
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_command_with_value() {
        let p = parse_command("/set $.bot.name hello").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.operation, "set");
        assert_eq!(p.path, "$.bot.name");
        assert_eq!(p.value, Value::String("hello".into()));
    }

    #[test]
    fn parses_command_without_value() {
        let p = parse_command("/get $.bot.name").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.value, Value::Null);
    }

    #[test]
    fn value_keeps_inner_spaces_and_newlines() {
        let p = parse_command("/set $.a line1 line2").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.value, Value::String("line1 line2".into()));
    }

    #[test]
    fn infers_scalars() {
        assert_eq!(infer_and_parse_value("1"), Value::from(1));
        assert_eq!(infer_and_parse_value("1.5"), Value::from(1.5));
        assert_eq!(infer_and_parse_value("true"), Value::Bool(true));
        assert_eq!(infer_and_parse_value("NULL"), Value::Null);
        assert_eq!(infer_and_parse_value("abc"), Value::String("abc".into()));
    }

    #[test]
    fn infers_json_containers() {
        assert!(matches!(infer_and_parse_value("[1,2]"), Value::Sequence(_)));
        assert!(matches!(infer_and_parse_value("{\"a\":1}"), Value::Mapping(_)));
    }

    #[test]
    fn quoted_numbers_stay_strings() {
        assert_eq!(infer_and_parse_value("'1'"), Value::String("1".into()));
        assert_eq!(infer_and_parse_value("\"true\""), Value::String("true".into()));
    }

    #[test]
    fn normalize_adds_dollar_prefix() {
        assert_eq!(normalize_path("bot.name"), "$.bot.name");
        assert_eq!(normalize_path("$.bot.name"), "$.bot.name");
    }

    #[test]
    fn executor_runs_get_set_del() {
        let mut h = YamlPathHandler::from_yaml("a: 1\n").unwrap_or_else(|e| panic!("{e}"));
        let mut ex = YamlCommandExecutor::new(&mut h);
        assert!(ex.execute("/set $.b 2").0);
        let (ok, _, value) = ex.execute("/get $.b");
        assert!(ok);
        assert_eq!(value, Some(Value::from(2)));
        assert!(ex.execute("/del $.b").0);
        assert!(!ex.execute("/get $.b").0);
        assert!(!ex.execute("/unknown $.b").0);
    }

    #[test]
    fn detect_type_order_matches_python() {
        assert_eq!(detect_type(&Value::Bool(true)), ValueType::Boolean);
        assert_eq!(detect_type(&Value::from(1)), ValueType::Integer);
        assert_eq!(detect_type(&Value::from(1.5)), ValueType::Float);
        assert_eq!(detect_type(&Value::Null), ValueType::Null);
    }
}
