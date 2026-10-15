//! 本地化标记解析，对应 Python 的 `utils/localization/parser.py`。
//!
//! 支持的行内标记：
//! - `{c:<color>}` / `{color:<color>}` 开启一个颜色 span，`{}` 关闭（栈式）。
//! - `{tg_e}` ... `{}` 内容为纯数字时生成一个自定义 emoji span。
//! - 未知标记原样保留（含「无配对关闭标签」时整段回填的行为）。
//! - 位置占位符 `%1`..`%n`、转义 `%%`，越界时原样保留。

use super::color;

/// 颜色类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorKind {
    /// `#rrggbb`
    Rgb,
    /// 语义色：default / danger / info / primary / secondary / success / warn
    Semantic,
}

/// 已解析的颜色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocColor {
    pub value: String,
    pub kind: ColorKind,
}

impl LocColor {
    pub fn is_rgb(&self) -> bool {
        self.kind == ColorKind::Rgb
    }

    pub fn is_semantic(&self) -> bool {
        self.kind == ColorKind::Semantic
    }
}

/// 一个文本片段。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocSpan {
    pub text: String,
    pub color: Option<LocColor>,
    pub emoji_id: Option<i64>,
}

/// 解析结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocMetadata {
    pub text: String,
    pub spans: Vec<LocSpan>,
}

impl LocMetadata {
    pub fn plain_text(&self) -> &str {
        &self.text
    }

    /// 第一个语义色，对应原版 `semantic_color`。
    pub fn semantic_color(&self) -> Option<&str> {
        self.spans
            .iter()
            .filter_map(|s| s.color.as_ref())
            .find(|c| c.is_semantic())
            .map(|c| c.value.as_str())
    }

    /// 按钮样式，对应原版 `button_style`。
    pub fn button_style(&self) -> Option<&str> {
        self.semantic_color()
    }
}

/// 语义色白名单。
const SEMANTIC_COLORS: &[&str] = &["default", "danger", "info", "primary", "secondary", "success", "warn"];

/// 本地化字符串解析器。
#[derive(Debug, Clone)]
pub struct LocParser {
    chars: Vec<char>,
}

impl LocParser {
    pub fn new(raw: &str) -> Self {
        Self {
            chars: raw.chars().collect(),
        }
    }

    pub fn parse(&self, args: &[String]) -> LocMetadata {
        let mut spans: Vec<LocSpan> = Vec::new();
        let mut color_stack: Vec<Option<LocColor>> = vec![None];
        let mut index = 0usize;
        let total = self.chars.len();

        while index < total {
            let Some(tag_start) = self.find_char('{', index) else {
                append_text(&mut spans, &self.slice(index, total), top(&color_stack), args);
                break;
            };
            let Some(tag_end) = self.find_char('}', tag_start + 1) else {
                append_text(&mut spans, &self.slice(index, total), top(&color_stack), args);
                break;
            };

            append_text(&mut spans, &self.slice(index, tag_start), top(&color_stack), args);

            let raw_tag = self.slice(tag_start, tag_end + 1);
            let tag = self.slice(tag_start + 1, tag_end).trim().to_string();
            index = tag_end + 1;

            if tag.is_empty() {
                if color_stack.len() > 1 {
                    color_stack.pop();
                } else {
                    append_raw_text(&mut spans, &raw_tag, top(&color_stack));
                }
                continue;
            }

            if is_color_tag(&tag) {
                match parse_color_tag(&tag) {
                    Some(parsed) => color_stack.push(Some(parsed)),
                    None => match self.find_next_close(index) {
                        None => append_raw_text(&mut spans, &raw_tag, top(&color_stack)),
                        Some((_, close_end)) => {
                            let whole = self.slice(tag_start, close_end);
                            append_raw_text(&mut spans, &whole, top(&color_stack));
                            index = close_end;
                        }
                    },
                }
                continue;
            }

            if tag.to_lowercase() == "tg_e" {
                match self.find_next_close(index) {
                    None => append_raw_text(&mut spans, &raw_tag, top(&color_stack)),
                    Some((close_start, close_end)) => {
                        let payload = format_args(&self.slice(index, close_start), args).trim().to_string();
                        let is_numeric = !payload.is_empty() && payload.chars().all(|c| c.is_ascii_digit());
                        if is_numeric {
                            spans.push(LocSpan {
                                text: String::new(),
                                color: top(&color_stack),
                                emoji_id: payload.parse::<i64>().ok(),
                            });
                        } else {
                            let whole = self.slice(tag_start, close_end);
                            append_raw_text(&mut spans, &whole, top(&color_stack));
                        }
                        index = close_end;
                    }
                }
                continue;
            }

            append_raw_text(&mut spans, &raw_tag, top(&color_stack));
        }

        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        LocMetadata { text, spans }
    }

    fn slice(&self, start: usize, end: usize) -> String {
        self.chars[start.min(self.chars.len())..end.min(self.chars.len())]
            .iter()
            .collect()
    }

    fn find_char(&self, needle: char, from: usize) -> Option<usize> {
        self.chars
            .iter()
            .enumerate()
            .skip(from)
            .find(|(_, c)| **c == needle)
            .map(|(i, _)| i)
    }

    /// 查找下一个「空标签」`{}` 的 `(起始, 结束+1)`，对应 `_find_next_close`。
    fn find_next_close(&self, start: usize) -> Option<(usize, usize)> {
        let mut index = start;
        while index < self.chars.len() {
            let tag_start = self.find_char('{', index)?;
            let tag_end = self.find_char('}', tag_start + 1)?;
            if self.slice(tag_start + 1, tag_end).trim().is_empty() {
                return Some((tag_start, tag_end + 1));
            }
            index = tag_end + 1;
        }
        None
    }
}

fn top(stack: &[Option<LocColor>]) -> Option<LocColor> {
    stack.last().cloned().flatten()
}

fn is_color_tag(tag: &str) -> bool {
    match tag.split_once(':') {
        Some((name, _)) => matches!(name.trim().to_lowercase().as_str(), "c" | "color"),
        None => false,
    }
}

fn parse_color_tag(tag: &str) -> Option<LocColor> {
    let (_, value) = tag.split_once(':')?;
    let color_value = value.trim().to_lowercase();
    if color_value.is_empty() {
        return None;
    }

    if let Some(normalized) = color::parse(&color_value) {
        return Some(LocColor {
            value: normalized,
            kind: ColorKind::Rgb,
        });
    }

    if SEMANTIC_COLORS.contains(&color_value.as_str()) {
        return Some(LocColor {
            value: color_value,
            kind: ColorKind::Semantic,
        });
    }

    None
}

fn append_text(spans: &mut Vec<LocSpan>, text: &str, color: Option<LocColor>, args: &[String]) {
    if text.is_empty() {
        return;
    }
    let formatted = format_args(text, args);
    append_raw_text(spans, &formatted, color);
}

fn append_raw_text(spans: &mut Vec<LocSpan>, text: &str, color: Option<LocColor>) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.emoji_id.is_none()
        && last.color == color
    {
        last.text.push_str(text);
        return;
    }
    spans.push(LocSpan {
        text: text.to_string(),
        color,
        emoji_id: None,
    });
}

/// 位置占位符替换，对应 `_format_args`。
///
/// 规则：`%%` → `%`；`%1`..`%n` → 对应参数；索引越界或非法（如 `%0`、单独的 `%`）原样保留。
pub fn format_args(text: &str, args: &[String]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }

        if i + 1 < chars.len() && chars[i + 1] == '%' {
            out.push('%');
            i += 2;
            continue;
        }

        let mut j = i + 1;
        if j < chars.len() && ('1'..='9').contains(&chars[j]) {
            j += 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let token: String = chars[i..j].iter().collect();
            let idx: usize = token[1..].parse().unwrap_or(0);
            if idx >= 1 && idx <= args.len() {
                out.push_str(&args[idx - 1]);
            } else {
                out.push_str(&token);
            }
            i = j;
            continue;
        }

        out.push('%');
        i += 1;
    }

    out
}

/// 解析并返回元数据。
pub fn parse_loc(raw: &str, args: &[String]) -> LocMetadata {
    LocParser::new(raw).parse(args)
}

/// 只要纯文本。
pub fn loc_text(raw: &str, args: &[String]) -> String {
    parse_loc(raw, args).text
}

/// 返回 `(文本, 按钮样式)`。
pub fn loc_button(raw: &str, args: &[String]) -> (String, Option<String>) {
    let meta = parse_loc(raw, args);
    let style = meta.button_style().map(str::to_string);
    (meta.text, style)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_args() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(loc_text("hello", &no_args()), "hello");
    }

    #[test]
    fn positional_placeholders() {
        let args = vec!["A".to_string(), "B".to_string()];
        assert_eq!(loc_text("%1 and %2", &args), "A and B");
    }

    #[test]
    fn percent_escape() {
        assert_eq!(loc_text("100%%", &no_args()), "100%");
    }

    #[test]
    fn out_of_range_placeholder_is_kept() {
        let args = vec!["A".to_string()];
        assert_eq!(loc_text("%1 %2", &args), "A %2");
        assert_eq!(loc_text("%0", &no_args()), "%0");
        assert_eq!(loc_text("50%", &no_args()), "50%");
    }

    #[test]
    fn multi_digit_placeholder() {
        let args: Vec<String> = (1..=12).map(|i| i.to_string()).collect();
        assert_eq!(loc_text("%12", &args), "12");
    }

    #[test]
    fn semantic_color_span() {
        let meta = parse_loc("{c:danger}boom{}", &no_args());
        assert_eq!(meta.text, "boom");
        assert_eq!(meta.semantic_color(), Some("danger"));
        assert_eq!(meta.button_style(), Some("danger"));
    }

    #[test]
    fn nested_color_restores_outer() {
        let meta = parse_loc("{c:primary}a{c:danger}b{}c{}", &no_args());
        assert_eq!(meta.text, "abc");
        assert_eq!(meta.spans.len(), 3);
        assert_eq!(meta.spans[0].color.as_ref().map(|c| c.value.as_str()), Some("primary"));
        assert_eq!(meta.spans[1].color.as_ref().map(|c| c.value.as_str()), Some("danger"));
        assert_eq!(meta.spans[2].color.as_ref().map(|c| c.value.as_str()), Some("primary"));
    }

    #[test]
    fn rgb_color_tag_is_normalized() {
        let meta = parse_loc("{c:#FF0000}x{}", &no_args());
        assert_eq!(meta.spans[0].color.as_ref().map(|c| c.value.as_str()), Some("#ff0000"));
        assert!(meta.semantic_color().is_none());
    }

    #[test]
    fn unknown_color_keeps_raw_text() {
        let meta = parse_loc("{c:bogus}tail", &no_args());
        assert_eq!(meta.text, "{c:bogus}tail");
    }

    #[test]
    fn lone_close_tag_is_kept_literally() {
        let meta = parse_loc("a{}b", &no_args());
        assert_eq!(meta.text, "a{}b");
    }

    #[test]
    fn unknown_tag_is_kept_literally() {
        let meta = parse_loc("{b}x", &no_args());
        assert_eq!(meta.text, "{b}x");
    }

    #[test]
    fn tg_e_produces_emoji_span() {
        let meta = parse_loc("{tg_e}5368324170671202286{}", &no_args());
        assert_eq!(meta.text, "");
        assert_eq!(meta.spans.len(), 1);
        assert_eq!(meta.spans[0].emoji_id, Some(5368324170671202286));
    }

    #[test]
    fn tg_e_non_numeric_is_kept_literally() {
        let meta = parse_loc("{tg_e}abc{}", &no_args());
        assert_eq!(meta.text, "{tg_e}abc{}");
        assert!(meta.spans.iter().all(|s| s.emoji_id.is_none()));
    }

    #[test]
    fn tg_e_without_close_keeps_raw_tag() {
        let meta = parse_loc("{tg_e}abc", &no_args());
        assert_eq!(meta.text, "{tg_e}abc");
    }

    #[test]
    fn adjacent_same_color_spans_merge() {
        let meta = parse_loc("a{c:primary}b{}c", &no_args());
        // "a" 与 "b" 颜色不同，不合并；"c" 回到无色，也不合并
        assert_eq!(meta.spans.len(), 3);
    }

    #[test]
    fn placeholders_inside_colored_span() {
        let args = vec!["X".to_string()];
        let meta = parse_loc("{c:success}%1{}", &args);
        assert_eq!(meta.text, "X");
        assert_eq!(meta.semantic_color(), Some("success"));
    }
}
