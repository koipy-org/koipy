//! PyYAML `yaml.safe_dump` 的字节级对齐实现。
//!
//! 只覆盖本项目用到的子集：块级映射/序列、空集合的 flow 形态（`{}` / `[]`）、
//! 纯量（字符串 / 布尔 / 整数 / 浮点 / null）、无锚点无别名无标签。
//!
//! 对齐目标（`yaml 6.0.2`，`best_indent=2`、`best_width=80`、`best_line_break='\n'`）：
//! - `safe_dump(payload, allow_unicode=True, sort_keys=False)`（ClashMeta 产出）
//! - `safe_dump(self.yaml, encoding='utf-8')`（`ClashCleaner.save`，即
//!   `allow_unicode=False` + `sort_keys=True`）
//!
//! 关键语义（读自 venv 里的 `yaml/emitter.py` / `serializer.py` / `resolver.py`）：
//! - 纯量风格由 `analyze_scalar` + `choose_scalar_style` 决定：plain → 单引号 → 双引号。
//! - plain 还要求「字符串解析出的隐式标签 == str」，所以 `"true"` / `"8080"` /
//!   `"2024-06-17"` 这类字符串会被加引号（YAML 1.1 resolver 语义）。
//! - 长纯量在空白处按 `best_width=80` 折行，续行缩进为当前缩进 + 2。
//! - 映射值里的序列不额外缩进（`indentless`）：
//!   `key:\n- item`。

use serde_yaml::{Mapping, Sequence, Value};

#[derive(Debug, Clone, Copy)]
pub struct YamlDumpOptions {
    pub allow_unicode: bool,
    pub sort_keys: bool,
}

impl Default for YamlDumpOptions {
    fn default() -> Self {
        Self {
            allow_unicode: true,
            sort_keys: false,
        }
    }
}

/// 对应 `yaml.safe_dump(value, allow_unicode=..., sort_keys=...)`。
pub fn dump(value: &Value, options: YamlDumpOptions) -> String {
    let mut emitter = Emitter {
        out: String::new(),
        column: 0,
        indent: None,
        indents: Vec::new(),
        whitespace: true,
        indention: true,
        allow_unicode: options.allow_unicode,
        sort_keys: options.sort_keys,
    };
    emitter.emit_node(value, false, false, false, false);
    emitter.write_indent();
    emitter.out
}

const BEST_INDENT: usize = 2;
const BEST_WIDTH: usize = 80;

fn is_break(ch: char) -> bool {
    matches!(ch, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

struct Emitter {
    out: String,
    column: usize,
    indent: Option<usize>,
    indents: Vec<Option<usize>>,
    whitespace: bool,
    indention: bool,
    allow_unicode: bool,
    sort_keys: bool,
}

impl Emitter {
    fn write_indicator(&mut self, indicator: &str, need_whitespace: bool, whitespace: bool, indention: bool) {
        if self.whitespace || !need_whitespace {
            self.out.push_str(indicator);
            self.column += indicator.chars().count();
        } else {
            let data = format!(" {indicator}");
            self.out.push_str(&data);
            self.column += data.chars().count();
        }
        self.whitespace = whitespace;
        self.indention = self.indention && indention;
    }

    fn write_line_break(&mut self) {
        self.out.push('\n');
        self.whitespace = true;
        self.indention = true;
        self.column = 0;
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.write_line_break();
        }
        if self.column < indent {
            self.whitespace = true;
            for _ in self.column..indent {
                self.out.push(' ');
            }
            self.column = indent;
        }
    }

    fn increase_indent(&mut self, flow: bool, indentless: bool) {
        self.indents.push(self.indent);
        match self.indent {
            None => {
                if flow {
                    self.indent = Some(BEST_INDENT);
                } else {
                    self.indent = Some(0);
                }
            }
            Some(current) => {
                if !indentless {
                    self.indent = Some(current + BEST_INDENT);
                }
            }
        }
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().flatten();
    }

    fn emit_node(&mut self, value: &Value, _sequence: bool, mapping: bool, simple_key: bool, root: bool) {
        match value {
            Value::Mapping(map) if map.is_empty() => {
                self.write_indicator("{", true, true, false);
                self.write_indicator("}", false, false, false);
            }
            Value::Sequence(seq) if seq.is_empty() => {
                self.write_indicator("[", true, true, false);
                self.write_indicator("]", false, false, false);
            }
            Value::Mapping(map) => self.emit_block_mapping(map),
            Value::Sequence(seq) => {
                let indentless = mapping && !self.indention;
                self.emit_block_sequence(seq, indentless);
            }
            scalar => self.emit_scalar(scalar, simple_key, root),
        }
    }

    fn emit_block_mapping(&mut self, map: &Mapping) {
        self.increase_indent(false, false);
        let items: Vec<(Value, Value)> = if self.sort_keys {
            let mut items: Vec<(Value, Value)> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            if items.iter().all(|(k, _)| matches!(k, Value::String(_))) {
                items.sort_by(|a, b| {
                    let ak = a.0.as_str().unwrap_or_default();
                    let bk = b.0.as_str().unwrap_or_default();
                    ak.cmp(bk)
                });
            }
            items
        } else {
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };

        for (key, value) in items {
            self.write_indent();
            let key_text = scalar_text(&key);
            let analysis = analyze_scalar(&key_text, self.allow_unicode);
            let simple = matches!(key, Value::Mapping(_) | Value::Sequence(_))
                || (key_text.chars().count() < 128 && !analysis.empty && !analysis.multiline);
            if simple {
                self.emit_scalar(&key, true, false);
                self.write_indicator(":", false, false, false);
            } else {
                self.write_indicator("?", true, false, true);
                self.emit_scalar(&key, false, false);
                self.write_indent();
                self.write_indicator(":", true, false, true);
            }
            self.emit_node(&value, false, true, false, false);
        }
        self.pop_indent();
    }

    fn emit_block_sequence(&mut self, seq: &Sequence, indentless: bool) {
        self.increase_indent(false, indentless);
        for item in seq {
            self.write_indent();
            self.write_indicator("-", true, false, true);
            self.emit_node(item, true, false, false, false);
        }
        self.pop_indent();
    }

    fn emit_scalar(&mut self, value: &Value, simple_key: bool, root: bool) {
        self.increase_indent(true, false);
        let text = scalar_text(value);
        let analysis = analyze_scalar(&text, self.allow_unicode);
        let style = choose_scalar_style(&text, &analysis, simple_key, is_string(value));
        let split = !simple_key;
        match style {
            '\'' => self.write_single_quoted(&text, split),
            '"' => self.write_double_quoted(&text, split),
            _ => self.write_plain(&text, split, root),
        }
        self.pop_indent();
    }

    fn write_plain(&mut self, text: &str, split: bool, root: bool) {
        let _ = root; // 对应 open_ended 标记；单文档场景无输出差异。
        if text.is_empty() {
            return;
        }
        if !self.whitespace {
            self.out.push(' ');
            self.column += 1;
        }
        self.whitespace = false;
        self.indention = false;

        let chars: Vec<char> = text.chars().collect();
        let (mut start, mut end) = (0usize, 0usize);
        let mut spaces = false;
        let mut _breaks = false;
        while end <= chars.len() {
            let ch = if end < chars.len() { Some(chars[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > BEST_WIDTH && split {
                        self.write_indent();
                        self.whitespace = false;
                        self.indention = false;
                    } else {
                        self.write_run(&chars[start..end]);
                    }
                    start = end;
                }
            } else if _breaks {
                // 对应 write_plain 的 breaks 分支；plain 不会用于含换行的文本，
                // 但为保持与 PyYAML 逐语句一致仍完整移植。
                if ch.is_none_or(|c| !is_break(c)) {
                    if chars[start] == '\n' {
                        self.write_line_break();
                    }
                    for br in &chars[start..end] {
                        if *br == '\n' {
                            self.write_line_break();
                        } else {
                            self.out.push(*br);
                            self.whitespace = true;
                            self.indention = true;
                            self.column = 0;
                        }
                    }
                    self.write_indent();
                    self.whitespace = false;
                    self.indention = false;
                    start = end;
                }
            } else if ch.is_none() || ch == Some(' ') || ch.is_some_and(is_break) {
                self.write_run(&chars[start..end]);
                start = end;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                _breaks = is_break(c);
            }
            end += 1;
        }
    }

    fn write_run(&mut self, run: &[char]) {
        let data: String = run.iter().collect();
        self.column += data.chars().count();
        self.out.push_str(&data);
    }

    fn write_single_quoted(&mut self, text: &str, split: bool) {
        self.write_indicator("'", true, false, false);
        let chars: Vec<char> = text.chars().collect();
        let (mut start, mut end) = (0usize, 0usize);
        let mut spaces = false;
        let mut breaks = false;
        while end <= chars.len() {
            let ch = if end < chars.len() { Some(chars[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > BEST_WIDTH && split && start != 0 && end != chars.len() {
                        self.write_indent();
                    } else {
                        self.write_run(&chars[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if ch.is_none_or(|c| !is_break(c)) {
                    if chars[start] == '\n' {
                        self.write_line_break();
                    }
                    for br in &chars[start..end] {
                        if *br == '\n' {
                            self.write_line_break();
                        } else {
                            // 对应 write_line_break(br)：非 \n 的换行符原样写出。
                            self.out.push(*br);
                            self.whitespace = true;
                            self.indention = true;
                            self.column = 0;
                        }
                    }
                    self.write_indent();
                    start = end;
                }
            } else if (ch.is_none() || ch == Some(' ') || ch.is_some_and(is_break) || ch == Some('\'')) && start < end {
                self.write_run(&chars[start..end]);
                start = end;
            }
            if ch == Some('\'') {
                self.out.push_str("''");
                self.column += 2;
                start = end + 1;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = is_break(c);
            }
            end += 1;
        }
        self.write_indicator("'", false, false, false);
    }

    fn write_double_quoted(&mut self, text: &str, split: bool) {
        self.write_indicator("\"", true, false, false);
        let chars: Vec<char> = text.chars().collect();
        let (mut start, mut end) = (0usize, 0usize);
        while end <= chars.len() {
            let ch = if end < chars.len() { Some(chars[end]) } else { None };
            let needs_escape = match ch {
                None => true,
                Some(c) => {
                    matches!(c, '"' | '\\' | '\u{85}' | '\u{2028}' | '\u{2029}' | '\u{FEFF}')
                        || !(('\u{20}'..='\u{7E}').contains(&c)
                            || (self.allow_unicode
                                && (matches!(c, '\u{A0}'..='\u{D7FF}') || matches!(c, '\u{E000}'..='\u{FFFD}'))))
                }
            };
            if needs_escape {
                if start < end {
                    self.write_run(&chars[start..end]);
                    start = end;
                }
                if let Some(c) = ch {
                    let data = escape_double_quoted(c);
                    self.column += data.chars().count();
                    self.out.push_str(&data);
                    start = end + 1;
                }
            }
            if 0 < end && end < chars.len() - 1 && (ch == Some(' ') || start >= end) {
                let run_len = end.saturating_sub(start);
                if self.column + run_len > BEST_WIDTH && split {
                    let data: String = chars[start..end].iter().collect();
                    self.out.push_str(&data);
                    self.out.push('\\');
                    self.column += data.chars().count() + 1;
                    if start < end {
                        start = end;
                    }
                    self.write_indent();
                    self.whitespace = false;
                    self.indention = false;
                    if chars.get(start) == Some(&' ') {
                        self.out.push('\\');
                        self.column += 1;
                    }
                }
            }
            end += 1;
        }
        self.write_indicator("\"", false, false, false);
    }
}

fn escape_double_quoted(ch: char) -> String {
    let simple = match ch {
        '\0' => "0",
        '\u{7}' => "a",
        '\u{8}' => "b",
        '\t' => "t",
        '\n' => "n",
        '\u{b}' => "v",
        '\u{c}' => "f",
        '\r' => "r",
        '\u{1b}' => "e",
        '"' => "\"",
        '\\' => "\\",
        '\u{85}' => "N",
        '\u{a0}' => "_",
        '\u{2028}' => "L",
        '\u{2029}' => "P",
        _ => "",
    };
    if !simple.is_empty() {
        return format!("\\{simple}");
    }
    let code = ch as u32;
    if code <= 0xFF {
        format!("\\x{code:02X}")
    } else if code <= 0xFFFF {
        format!("\\u{code:04X}")
    } else {
        format!("\\U{code:08X}")
    }
}

// ---------------------------------------------------------------- 纯量分析

#[derive(Debug, Clone, Copy)]
struct ScalarAnalysis {
    empty: bool,
    multiline: bool,
    #[allow(dead_code)]
    allow_flow_plain: bool,
    allow_block_plain: bool,
    allow_single_quoted: bool,
}

/// 对应 `Emitter.analyze_scalar`。
fn analyze_scalar(scalar: &str, allow_unicode: bool) -> ScalarAnalysis {
    if scalar.is_empty() {
        return ScalarAnalysis {
            empty: true,
            multiline: false,
            allow_flow_plain: false,
            allow_block_plain: true,
            allow_single_quoted: true,
        };
    }

    let chars: Vec<char> = scalar.chars().collect();
    let mut block_indicators = false;
    let mut flow_indicators = false;
    let mut line_breaks = false;
    let mut special_characters = false;

    let mut leading_space = false;
    let mut leading_break = false;
    let mut trailing_space = false;
    let mut trailing_break = false;
    let mut break_space = false;
    let mut space_break = false;

    if scalar.starts_with("---") || scalar.starts_with("...") {
        block_indicators = true;
        flow_indicators = true;
    }

    let mut preceded_by_whitespace = true;
    let mut followed_by_whitespace = chars.len() == 1
        || matches!(
            chars[1],
            '\0' | ' ' | '\t' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
    let mut previous_space = false;
    let mut previous_break = false;

    let len = chars.len();
    for (index, &ch) in chars.iter().enumerate() {
        if index == 0 {
            if matches!(
                ch,
                '#' | ',' | '[' | ']' | '{' | '}' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`'
            ) {
                flow_indicators = true;
                block_indicators = true;
            }
            if matches!(ch, '?' | ':') {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '-' && followed_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        } else {
            if matches!(ch, ',' | '?' | '[' | ']' | '{' | '}') {
                flow_indicators = true;
            }
            if ch == ':' {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '#' && preceded_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        }

        if is_break(ch) {
            line_breaks = true;
        }
        if !(ch == '\n' || ('\u{20}'..='\u{7E}').contains(&ch)) {
            let unicode_ok = matches!(ch, '\u{85}')
                || matches!(ch, '\u{A0}'..='\u{D7FF}')
                || matches!(ch, '\u{E000}'..='\u{FFFD}')
                || matches!(ch, '\u{10000}'..='\u{10FFFF}');
            if unicode_ok && ch != '\u{FEFF}' {
                if !allow_unicode {
                    special_characters = true;
                }
            } else {
                special_characters = true;
            }
        }

        if ch == ' ' {
            if index == 0 {
                leading_space = true;
            }
            if index == len - 1 {
                trailing_space = true;
            }
            if previous_break {
                break_space = true;
            }
            previous_space = true;
            previous_break = false;
        } else if is_break(ch) {
            if index == 0 {
                leading_break = true;
            }
            if index == len - 1 {
                trailing_break = true;
            }
            if previous_space {
                space_break = true;
            }
            previous_space = false;
            previous_break = true;
        } else {
            previous_space = false;
            previous_break = false;
        }

        preceded_by_whitespace = matches!(ch, '\0' | ' ' | '\t' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}');
        let next = chars.get(index + 1).copied();
        followed_by_whitespace = match next {
            None => true,
            Some(c) => matches!(c, '\0' | ' ' | '\t' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'),
        };
    }

    let mut allow_flow_plain = true;
    let mut allow_block_plain = true;
    let mut allow_single_quoted = true;

    if leading_space || leading_break || trailing_space || trailing_break {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if break_space {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if space_break || special_characters {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if line_breaks {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if flow_indicators {
        allow_flow_plain = false;
    }
    if block_indicators {
        allow_block_plain = false;
    }

    ScalarAnalysis {
        empty: false,
        multiline: line_breaks,
        allow_flow_plain,
        allow_block_plain,
        allow_single_quoted,
    }
}

/// 对应 `Emitter.choose_scalar_style`（`event.style=None`、flow_level 恒为 0）。
///
/// `implicit0`：字符串只有在「按 YAML 1.1 resolver 解不出别的标签」时才允许 plain；
/// 非字符串纯量的文本（`true` / `8080` / `null` / `.inf`…）总是解析回自己的标签。
fn choose_scalar_style(text: &str, analysis: &ScalarAnalysis, simple_key_context: bool, is_str: bool) -> char {
    let implicit0 = !is_str || resolves_to_str(text);
    if implicit0 && !(simple_key_context && (analysis.empty || analysis.multiline)) && analysis.allow_block_plain {
        return ' ';
    }
    if analysis.allow_single_quoted && !(simple_key_context && analysis.multiline) {
        return '\'';
    }
    '"'
}

fn is_string(value: &Value) -> bool {
    matches!(value, Value::String(_))
}

// ---------------------------------------------------------------- 纯量文本化

/// 把 `Value` 转成 PyYAML representer 会写出的纯量文本。
pub fn scalar_text(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
    }
}

/// 对应 `SafeRepresenter.represent_float` 使用的 Python `repr`。
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return ".nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            ".inf".to_string()
        } else {
            "-.inf".to_string()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let abs = f.abs();
    if !(1e-4..1e16).contains(&abs) {
        let s = format!("{f:e}");
        let (mantissa, exponent) = s.split_once('e').unwrap_or((s.as_str(), "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.to_string()
        } else {
            format!("{mantissa}.0")
        };
        let ei: i64 = exponent.parse().unwrap_or(0);
        let sign = if ei < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", ei.abs())
    } else {
        let s = format!("{f}");
        if s.contains('.') { s } else { format!("{s}.0") }
    }
}

// ---------------------------------------------------------------- YAML 1.1 隐式标签

const BOOL_RE: &str = r"^(?:yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$";
const FLOAT_RE: &str = r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$";
const INT_RE: &str = r"^(?:[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$";
const NULL_RE: &str = r"^(?:~|null|Null|NULL| )$";
const TIMESTAMP_RE: &str = r"^(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[ \t]+)[0-9][0-9]?:[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?)$";

/// 对应 `Resolver.resolve`：字符串按 YAML 1.1 规则解析出的隐式标签。
fn resolve_implicit_tag(text: &str) -> &'static str {
    if text.is_empty() {
        return "null";
    }
    if regex::Regex::new(BOOL_RE).is_ok_and(|re| re.is_match(text)) {
        return "bool";
    }
    if regex::Regex::new(FLOAT_RE).is_ok_and(|re| re.is_match(text)) {
        return "float";
    }
    if regex::Regex::new(INT_RE).is_ok_and(|re| re.is_match(text)) {
        return "int";
    }
    if text == "<<" {
        return "merge";
    }
    if regex::Regex::new(NULL_RE).is_ok_and(|re| re.is_match(text)) {
        return "null";
    }
    if regex::Regex::new(TIMESTAMP_RE).is_ok_and(|re| re.is_match(text)) {
        return "timestamp";
    }
    if text == "=" {
        return "value";
    }
    "str"
}

fn resolves_to_str(text: &str) -> bool {
    resolve_implicit_tag(text) == "str"
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    fn dump_str(value: &Value) -> String {
        dump(value, YamlDumpOptions::default())
    }

    #[test]
    fn basic_mapping_shape() {
        let mut map = Mapping::new();
        map.insert(Value::String("a".into()), Value::from(1));
        map.insert(
            Value::String("list".into()),
            Value::Sequence(vec![Value::from("x"), Value::from("y")]),
        );
        map.insert(
            Value::String("nested".into()),
            Value::Mapping({
                let mut m = Mapping::new();
                m.insert(Value::String("b".into()), Value::from(true));
                m
            }),
        );
        assert_eq!(
            dump_str(&Value::Mapping(map)),
            "a: 1\nlist:\n- x\n- y\nnested:\n  b: true\n"
        );
    }

    #[test]
    fn empty_collections_use_flow_style() {
        let mut map = Mapping::new();
        map.insert(Value::String("a".into()), Value::Mapping(Mapping::new()));
        map.insert(Value::String("b".into()), Value::Sequence(Sequence::new()));
        assert_eq!(dump_str(&Value::Mapping(map)), "a: {}\nb: []\n");
    }

    #[test]
    fn bool_like_and_numeric_strings_get_quoted() {
        let mut map = Mapping::new();
        for (k, v) in [
            ("a", "true"),
            ("b", "8080"),
            ("c", "null"),
            ("d", "1.5"),
            ("e", "plain"),
            ("f", "2024-06-17"),
        ] {
            map.insert(Value::String(k.into()), Value::String(v.into()));
        }
        assert_eq!(
            dump_str(&Value::Mapping(map)),
            "a: 'true'\nb: '8080'\nc: 'null'\nd: '1.5'\ne: plain\nf: '2024-06-17'\n"
        );
    }

    #[test]
    fn empty_string_is_single_quoted() {
        let mut map = Mapping::new();
        map.insert(Value::String("a".into()), Value::String(String::new()));
        assert_eq!(dump_str(&Value::Mapping(map)), "a: ''\n");
    }

    #[test]
    fn leading_indicator_names_get_quoted() {
        let mut map = Mapping::new();
        map.insert(Value::String("n".into()), Value::String("- starts with dash".into()));
        map.insert(Value::String("h".into()), Value::String("# hash".into()));
        assert_eq!(dump_str(&Value::Mapping(map)), "n: '- starts with dash'\nh: '# hash'\n");
    }

    #[test]
    fn multiline_string_single_quoted_with_breaks() {
        let mut map = Mapping::new();
        map.insert(Value::String("m".into()), Value::String("line1\nline2".into()));
        assert_eq!(dump_str(&Value::Mapping(map)), "m: 'line1\n\n  line2'\n");
    }

    #[test]
    fn non_ascii_escaped_when_not_allow_unicode() {
        let mut map = Mapping::new();
        map.insert(Value::String("u".into()), Value::String("中文".into()));
        let out = dump(
            &Value::Mapping(map),
            YamlDumpOptions {
                allow_unicode: false,
                sort_keys: true,
            },
        );
        assert_eq!(out, "u: \"\\u4E2D\\u6587\"\n");
    }

    #[test]
    fn tab_forces_double_quotes() {
        let mut map = Mapping::new();
        map.insert(Value::String("t".into()), Value::String("tab\tinside".into()));
        assert_eq!(dump_str(&Value::Mapping(map)), "t: \"tab\\tinside\"\n");
    }

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(py_float_repr(1.5), "1.5");
        assert_eq!(py_float_repr(1e30), "1.0e+30");
        assert_eq!(py_float_repr(0.0001), "0.0001");
        assert_eq!(py_float_repr(1e-5), "1.0e-05");
        assert_eq!(py_float_repr(2.0), "2.0");
    }

    #[test]
    fn sequence_indentless_under_mapping_key() {
        let mut proxy = Mapping::new();
        proxy.insert(Value::String("name".into()), Value::String("n1".into()));
        proxy.insert(
            Value::String("alpn".into()),
            Value::Sequence(vec![Value::from("h2"), Value::from("http/1.1")]),
        );
        let mut map = Mapping::new();
        map.insert(
            Value::String("proxies".into()),
            Value::Sequence(vec![Value::Mapping(proxy)]),
        );
        let out = dump_str(&Value::Mapping(map));
        assert_eq!(out, "proxies:\n- name: n1\n  alpn:\n  - h2\n  - http/1.1\n");
    }
}
