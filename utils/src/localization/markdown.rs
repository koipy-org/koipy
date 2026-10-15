//! pyrogram 兼容的 markdown → Telegram entities。
//!
//! 原版全局设 `app.parse_mode = ParseMode.MARKDOWN`，所有 `msg.reply(...)` 都走
//! pyrogram 的 `Markdown.parse` → `HTML.parse` 两段管线。**不能**用 grammers 的
//! `InputMessage::markdown()` 代替：那是 pulldown-cmark(CommonMark)，不认 pyrogram 的
//! `**>`（可展开引用块），还会把段内换行合并、段间补 `\n\n`。
//!
//! 因此这里逐行复刻 pyrogram 的管线（`pyrogram/parser/markdown.py` + `html.py`）：
//! 1. `escape_and_create_quotes`：按行抽取引用块（`>` / `**>`…`||`），合并进一行；
//! 2. 定界符扫描：`**` `__` `--` `~~` `||` `` ` `` ``` ``` ``` `[t](u)` → HTML 标签；
//! 3. HTML → entities：标签栈 + 文本累加。
//!
//! **偏移量单位是 UTF-16 码元**（pyrogram 先 `add_surrogates` 再数长度），
//! 所以 emoji/CJK 混排时不能用 Rust 的 `char`/byte 计数。
//!
//! 已知未覆盖（koipy 文案里不出现，遇到会退化为普通文本）：
//! `![alt](tg://emoji?id=…)` 自定义 emoji、`![alt](tg://time?…)` 时间标记、
//! `mailto:` 链接、`<tg-emoji>` 等 HTML 原生标签。

use std::collections::{HashMap, HashSet};

/// 实体种类（中性表示，`koipy-core` 不依赖 Telegram crate）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityKind {
    Bold,
    Italic,
    Underline,
    Strike,
    Spoiler,
    Code,
    Pre { language: String },
    Blockquote { collapsed: bool },
    TextUrl { url: String },
    MentionName { user_id: i64 },
}

/// 一条实体。`offset` / `length` 以 **UTF-16 码元**计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEntity {
    pub kind: EntityKind,
    pub offset: usize,
    pub length: usize,
}

const BOLD_DELIM: &str = "**";
const ITALIC_DELIM: &str = "__";
const UNDERLINE_DELIM: &str = "--";
const STRIKE_DELIM: &str = "~~";
const SPOILER_DELIM: &str = "||";
const CODE_DELIM: &str = "`";
const PRE_DELIM: &str = "```";
const BLOCKQUOTE_DELIM: &str = ">";
const BLOCKQUOTE_EXPANDABLE_DELIM: &str = "**>";
const BLOCKQUOTE_EXPANDABLE_END_DELIM: &str = "||";

/// 定界符的尝试顺序（= `MARKDOWN_RE` 里各分支的书写顺序）。
const DELIMS: [&str; 7] = [
    PRE_DELIM,
    CODE_DELIM,
    STRIKE_DELIM,
    UNDERLINE_DELIM,
    ITALIC_DELIM,
    BOLD_DELIM,
    SPOILER_DELIM,
];

fn is_fixed_width_delim(delim: &str) -> bool {
    delim == CODE_DELIM || delim == PRE_DELIM
}

/// 解析 markdown：返回（纯文本, 实体列表）。
///
/// 对应 pyrogram `Parser.parse` 里 markdown 两个模式：
/// - `ParseMode.DEFAULT` → `strict = false`
/// - `ParseMode.MARKDOWN`（koipy 默认）→ `strict = true`
///
/// 入口的 `str(text or "").strip()` 也一并在这里做（原版对所有 mode 都先 strip）。
pub fn parse_markdown(text: &str, strict: bool) -> (String, Vec<TextEntity>) {
    let stripped = text.trim();
    let quoted = escape_and_create_quotes(stripped, strict);
    let html = apply_delims(&quoted);
    html_to_entities(&html)
}

/// Python `html.escape(s)`（`quote=True`）。
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

/// strict 时对行内容做转义（原版 `html.escape(...) if strict else ...`）。
fn maybe_escape(text: String, strict: bool) -> String {
    if strict { html_escape(&text) } else { text }
}

// ---------------------------------------------------------------------------
// 1) 引用块抽取（`escape_and_create_quotes`，strict=False）
// ---------------------------------------------------------------------------

/// 去掉行首定界符：`"> "` / `">"` / `"**> "` / `"**>"`。
fn strip_line_delim(line: &str, delim: &str) -> String {
    let with_space = format!("{delim} ");
    if let Some(rest) = line.strip_prefix(with_space.as_str()) {
        return rest.to_string();
    }
    line.strip_prefix(delim).unwrap_or(line).to_string()
}

fn create_blockquote(lines: &mut [Option<String>], to_quote: &mut Vec<(usize, String)>, expandable: bool) {
    if to_quote.is_empty() {
        return;
    }
    let joined = to_quote
        .iter()
        .map(|(_, line)| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let first = to_quote[0].0;
    let tag = if expandable {
        "<blockquote expandable>"
    } else {
        "<blockquote>"
    };
    lines[first] = Some(format!("{tag}{joined}</blockquote>"));
    for (index, _) in &to_quote[1..] {
        lines[*index] = None;
    }
    to_quote.clear();
}

fn escape_and_create_quotes(text: &str, strict: bool) -> String {
    // Python `str.splitlines()`；koipy 文案只有 `\n`，按 `\n` 切分等价。
    let mut lines: Vec<Option<String>> = text.split('\n').map(|l| Some(l.to_string())).collect();
    let mut html_escaped = vec![false; lines.len()];
    let mut to_quote: Vec<(usize, String)> = Vec::new();

    // 可展开引用块：`**>` 开头 → `||` 结尾
    let mut inside_blockquote = false;
    for index in 0..lines.len() {
        let line = lines[index].clone().unwrap_or_default();
        if line.starts_with(BLOCKQUOTE_EXPANDABLE_DELIM) && !inside_blockquote {
            let parsed = strip_line_delim(&line, BLOCKQUOTE_EXPANDABLE_DELIM);
            to_quote.push((index, maybe_escape(parsed, strict)));
            html_escaped[index] = true;
            inside_blockquote = true;
            continue;
        } else if line.ends_with(BLOCKQUOTE_EXPANDABLE_END_DELIM) && inside_blockquote {
            let stripped = if line.starts_with(BLOCKQUOTE_DELIM) {
                strip_line_delim(&line, BLOCKQUOTE_DELIM)
            } else {
                line.clone()
            };
            let parsed = stripped[..stripped.len() - BLOCKQUOTE_EXPANDABLE_END_DELIM.len()].to_string();
            to_quote.push((index, maybe_escape(parsed, strict)));
            html_escaped[index] = true;
            inside_blockquote = false;
            create_blockquote(&mut lines, &mut to_quote, true);
        }
        if inside_blockquote {
            let parsed = strip_line_delim(&line, BLOCKQUOTE_DELIM);
            to_quote.push((index, maybe_escape(parsed, strict)));
            html_escaped[index] = true;
        }
    }

    // 单行 / 连续引用块：`>` 开头
    for index in 0..lines.len() {
        if lines[index].is_none() {
            continue;
        }
        let line = lines[index].clone().unwrap_or_default();
        if line.starts_with(BLOCKQUOTE_DELIM) {
            let parsed = strip_line_delim(&line, BLOCKQUOTE_DELIM);
            to_quote.push((index, maybe_escape(parsed, strict)));
            html_escaped[index] = true;
        } else if !to_quote.is_empty() {
            create_blockquote(&mut lines, &mut to_quote, false);
        }
    }
    create_blockquote(&mut lines, &mut to_quote, false);

    if strict {
        for (index, line) in lines.iter_mut().enumerate() {
            if html_escaped[index] {
                continue;
            }
            if let Some(current) = line {
                *current = html_escape(current);
            }
        }
    }

    lines.into_iter().flatten().collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------
// 2) 定界符 → HTML
// ---------------------------------------------------------------------------

/// 一次正则匹配（`({delim})|(!?)\[(.+?)\]\((.+?)\)`）。
struct DelimMatch {
    start: usize,
    /// 命中的定界符（链接匹配时为 `None`）。
    delim: Option<&'static str>,
    /// 链接形态：`(is_emoji_like, text_url, url)`。
    link: Option<(bool, String, String)>,
}

fn chars_start_with(chars: &[char], at: usize, needle: &str) -> bool {
    let mut i = at;
    for ch in needle.chars() {
        if chars.get(i) != Some(&ch) {
            return false;
        }
        i += 1;
    }
    true
}

/// 在 `at` 处尝试匹配 `(!?)\[(.+?)\]\((.+?)\)`（`.` 不匹配换行，非贪婪 + 回溯）。
fn try_link(chars: &[char], at: usize) -> Option<(usize, bool, String, String)> {
    let mut i = at;
    let emoji_like = if chars.get(i) == Some(&'!') {
        i += 1;
        true
    } else {
        false
    };
    if chars.get(i) != Some(&'[') {
        return None;
    }
    i += 1;
    // `(.+?)` 不能为空、不含换行；逐个候选 `]`（正则回溯等价于「取第一个能凑成整体的」）。
    let mut text_url: Option<String> = None;
    let mut after = 0usize;
    let mut j = i;
    while j < chars.len() {
        let ch = chars[j];
        if ch == '\n' {
            break;
        }
        if ch == ']' && j > i {
            let candidate: String = chars[i..j].iter().collect();
            if chars.get(j + 1) == Some(&'(') {
                text_url = Some(candidate);
                after = j + 2;
                break;
            }
        }
        j += 1;
    }
    let text_url = text_url?;
    // `(.+?)`：不能为空、不含换行
    let mut url = String::new();
    let mut k = after;
    while k < chars.len() {
        let ch = chars[k];
        if ch == '\n' {
            return None;
        }
        if ch == ')' && !url.is_empty() {
            return Some((k + 1 - at, emoji_like, text_url, url));
        }
        url.push(ch);
        k += 1;
    }
    None
}

fn find_delim_matches(chars: &[char]) -> Vec<DelimMatch> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut hit: Option<&'static str> = None;
        for delim in DELIMS {
            if chars_start_with(chars, i, delim) {
                hit = Some(delim);
                break;
            }
        }
        if let Some(delim) = hit {
            out.push(DelimMatch {
                start: i,
                delim: Some(delim),
                link: None,
            });
            i += delim.chars().count();
            continue;
        }
        if let Some((len, emoji_like, text_url, url)) = try_link(chars, i) {
            out.push(DelimMatch {
                start: i,
                delim: None,
                link: Some((emoji_like, text_url, url)),
            });
            i += len;
            continue;
        }
        i += 1;
    }
    out
}

/// Python `utils.replace_once(source, old, new, start)`（按字符索引切片）。
fn replace_once(chars: &[char], old: &str, new: &str, start: usize) -> Vec<char> {
    let start = start.min(chars.len());
    let old_chars: Vec<char> = old.chars().collect();
    let tail = &chars[start..];
    let mut found = None;
    if !old_chars.is_empty() && old_chars.len() <= tail.len() {
        for idx in 0..=tail.len() - old_chars.len() {
            if tail[idx..idx + old_chars.len()] == old_chars[..] {
                found = Some(idx);
                break;
            }
        }
    }
    let mut out: Vec<char> = chars[..start].to_vec();
    match found {
        Some(idx) => {
            out.extend_from_slice(&tail[..idx]);
            out.extend(new.chars());
            out.extend_from_slice(&tail[idx + old_chars.len()..]);
        }
        None => out.extend_from_slice(tail),
    }
    out
}

fn tag_for(delim: &str) -> Option<&'static str> {
    Some(match delim {
        BOLD_DELIM => "b",
        ITALIC_DELIM => "i",
        UNDERLINE_DELIM => "u",
        STRIKE_DELIM => "s",
        CODE_DELIM => "code",
        PRE_DELIM => "pre",
        SPOILER_DELIM => "spoiler",
        _ => return None,
    })
}

fn apply_delims(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let matches = find_delim_matches(&chars);
    let mut open_delims: HashSet<&'static str> = HashSet::new();
    let mut is_fixed_width = false;

    for m in matches {
        let start = m.start;
        let Some(delim) = m.delim else {
            // 链接 / 自定义 emoji：koipy 只用到普通文本链接，其余原样保留。
            if let Some((emoji_like, text_url, url)) = m.link
                && !emoji_like
            {
                let full: String = format!("[{text_url}]({url})");
                let markup = format!("<a href=\"{url}\">{text_url}</a>");
                chars = replace_once(&chars, &full, &markup, start);
            }
            continue;
        };

        if is_fixed_width_delim(delim) {
            is_fixed_width = !is_fixed_width;
        }
        if is_fixed_width && !is_fixed_width_delim(delim) {
            continue;
        }

        let Some(tag) = tag_for(delim) else {
            continue;
        };
        let rendered = if open_delims.insert(delim) {
            format!("<{tag}>")
        } else {
            open_delims.remove(delim);
            format!("</{tag}>")
        };

        if delim == PRE_DELIM && open_delims.contains(PRE_DELIM) {
            // 语言取「当前文本里第一个 ``` 到行尾」——复刻原版 `text.find(PRE_DELIM)`。
            let rest: String = chars.iter().collect();
            let from = rest.find(PRE_DELIM).unwrap_or(0);
            let line = rest[from..].split('\n').next().unwrap_or_default();
            let language = line.strip_prefix(PRE_DELIM).unwrap_or(line);
            chars = replace_once(&chars, line, &format!("<pre language=\"{language}\">"), start);
            continue;
        }

        chars = replace_once(&chars, delim, &rendered, start);
    }
    chars.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 3) HTML → entities（偏移量按 UTF-16 码元）
// ---------------------------------------------------------------------------

/// 把 UTF-8 串追加成 UTF-16 码元序列。
fn push_utf16(out: &mut Vec<u16>, text: &str) {
    for unit in text.encode_utf16() {
        out.push(unit);
    }
}

/// 复刻 `HTML.parse` 开头两个 `re.sub`：裁掉首尾标签外侧的空白。
fn trim_around_tags(text: &str) -> String {
    let mut out = text.to_string();
    // ^\s*(<[\w<>=\s"]*>)\s*  →  \1
    if let Some(rest) = out.trim_start().strip_prefix('<')
        && let Some(gt) = rest.find('>')
    {
        let tag_body = &rest[..gt];
        let is_tag = !tag_body.is_empty()
            && tag_body
                .chars()
                .all(|c| c.is_alphanumeric() || c == '<' || c == '>' || c == '=' || c == ' ' || c == '"');
        if is_tag {
            let tag = format!("<{tag_body}>");
            let after = out.trim_start()[tag.len()..].trim_start().to_string();
            out = format!("{tag}{after}");
        }
    }
    // \s*(</[\w</>]*>)\s*$  →  \1
    let trimmed_end = out.trim_end();
    if trimmed_end.ends_with('>')
        && let Some(lt) = trimmed_end.rfind("</")
    {
        let tail = &trimmed_end[lt + 2..];
        let is_end_tag = tail.ends_with('>')
            && tail[..tail.len() - 1]
                .chars()
                .all(|c| c.is_alphanumeric() || c == '<' || c == '/' || c == '>');
        if is_end_tag {
            out = format!("{}{}", trimmed_end[..lt].trim_end(), &trimmed_end[lt..]);
        }
    }
    out
}

/// 解码一个命名/数字字符引用。
fn decode_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        other => {
            if let Some(hex) = other.strip_prefix("#x").or_else(|| other.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = other.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            }
        }
    }
}

/// 最小化的 `html.unescape`（常见命名实体 + 数字引用）。
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            let semi = chars[i..].iter().position(|c| *c == ';').map(|p| i + p);
            if let Some(semi) = semi {
                let name: String = chars[i + 1..semi].iter().collect();
                if let Some(ch) = decode_entity(&name) {
                    out.push(ch);
                    i = semi + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 解析一个开标签：返回（标签名, 属性表）。
fn parse_start_tag(body: &str) -> (String, HashMap<String, String>) {
    let mut chars = body.chars().peekable();
    let mut name = String::new();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
            name.push(ch);
            chars.next();
        } else {
            break;
        }
    }
    let rest: String = chars.collect();
    let mut attrs = HashMap::new();
    let mut i = 0;
    let bytes: Vec<char> = rest.chars().collect();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_whitespace() || bytes[i] == '/') {
            i += 1;
        }
        let mut key = String::new();
        while i < bytes.len() && bytes[i] != '=' && !bytes[i].is_whitespace() {
            key.push(bytes[i]);
            i += 1;
        }
        if key.is_empty() {
            break;
        }
        while i < bytes.len() && bytes[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == '=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == '"' || bytes[i] == '\'') {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    value.push(bytes[i]);
                    i += 1;
                }
                i += 1;
            } else {
                while i < bytes.len() && !bytes[i].is_whitespace() {
                    value.push(bytes[i]);
                    i += 1;
                }
            }
        }
        attrs.insert(key.to_ascii_lowercase(), unescape(&value));
    }
    (name.to_ascii_lowercase(), attrs)
}

fn entity_for_start_tag(tag: &str, attrs: &HashMap<String, String>) -> Option<EntityKind> {
    Some(match tag {
        "b" | "strong" => EntityKind::Bold,
        "i" | "em" => EntityKind::Italic,
        "u" | "ins" => EntityKind::Underline,
        "s" | "del" | "strike" => EntityKind::Strike,
        "blockquote" => EntityKind::Blockquote {
            collapsed: attrs.contains_key("expandable"),
        },
        "code" => EntityKind::Code,
        "pre" => EntityKind::Pre {
            language: attrs.get("language").cloned().unwrap_or_default(),
        },
        "spoiler" | "tg-spoiler" => EntityKind::Spoiler,
        "a" => {
            let url = attrs.get("href").cloned().unwrap_or_default();
            if let Some(user_id) = parse_mention(&url) {
                EntityKind::MentionName { user_id }
            } else if url.starts_with("mailto:") {
                return None;
            } else {
                EntityKind::TextUrl { url }
            }
        }
        _ => return None,
    })
}

/// `tg://user?id=(\d+)`（对应 `Parser.MENTION_RE.match`，要求整串前缀匹配）。
fn parse_mention(url: &str) -> Option<i64> {
    let rest = url.strip_prefix("tg://user?id=")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn html_to_entities(html: &str) -> (String, Vec<TextEntity>) {
    let html = trim_around_tags(html);
    let chars: Vec<char> = html.chars().collect();

    let mut out: Vec<u16> = Vec::new();
    let mut entities: Vec<TextEntity> = Vec::new();
    let mut open: HashMap<String, Vec<(EntityKind, usize)>> = HashMap::new();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '<' {
            // 标签名必须以 ASCII 字母开头（否则 HTMLParser 当普通数据，如 `<订阅链接>`）。
            let next = chars.get(i + 1).copied();
            let is_end = next == Some('/');
            let name_start = if is_end { i + 2 } else { i + 1 };
            let name_first = chars.get(name_start).copied();
            let is_tag = matches!(name_first, Some(c) if c.is_ascii_alphabetic());
            if !is_tag {
                push_data(&mut out, &mut open, &chars[i..i + 1].iter().collect::<String>());
                i += 1;
                continue;
            }
            let Some(rel_gt) = chars[i..].iter().position(|c| *c == '>') else {
                // 没有闭合 `>`：HTMLParser 在 close() 时把剩余内容当数据。
                let rest: String = chars[i..].iter().collect();
                push_data(&mut out, &mut open, &rest);
                break;
            };
            let gt = i + rel_gt;
            let body: String = chars[name_start..gt].iter().collect();
            if is_end {
                let name: String = body.trim().to_ascii_lowercase();
                if let Some(stack) = open.get_mut(&name)
                    && let Some((kind, offset)) = stack.pop()
                {
                    let length = out.len() - offset;
                    entities.push(TextEntity { kind, offset, length });
                    if stack.is_empty() {
                        open.remove(&name);
                    }
                }
            } else {
                let (name, attrs) = parse_start_tag(&body);
                if let Some(kind) = entity_for_start_tag(&name, &attrs) {
                    open.entry(name).or_default().push((kind, out.len()));
                }
            }
            i = gt + 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i] != '<' {
            i += 1;
        }
        let data: String = chars[start..i].iter().collect();
        push_data(&mut out, &mut open, &data);
    }

    // 零长度实体丢弃；按 offset 稳定排序（对应原版 `sorted(..., key=offset)`）。
    entities.retain(|e| e.length > 0);
    entities.sort_by_key(|e| e.offset);

    (String::from_utf16_lossy(&out), entities)
}

/// 追加一段文本：长度不需要增量累加 —— 实体长度在收尾时按 `out.len() - offset` 算。
///
/// ⚠️ 这里 unescape **两次**：Python 的 `HTMLParser` 默认 `convert_charrefs=True`，
/// 进 `handle_data` 前已经解过一次字符引用，而 `handle_data` 里又 `html.unescape` 一次。
/// （`AT&T &amp; &lt;tag&gt; &#65;` 经 strict 转义后再双解 → `AT&T & <tag> A`。）
fn push_data(out: &mut Vec<u16>, _open: &mut HashMap<String, Vec<(EntityKind, usize)>>, data: &str) {
    if data.is_empty() {
        return;
    }
    let once = unescape(data);
    let twice = unescape(&once);
    push_utf16(out, &twice);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// koipy 的 `app.parse_mode = ParseMode.MARKDOWN` → strict=true。
    fn kinds(text: &str) -> (String, Vec<TextEntity>) {
        parse_markdown(text, true)
    }

    #[test]
    fn plain_text_is_untouched() {
        let (text, entities) = kinds("没有任何标记的一行中文 with English 123");
        assert_eq!(text, "没有任何标记的一行中文 with English 123");
        assert!(entities.is_empty());
    }

    #[test]
    fn bold_and_code() {
        let (text, entities) = kinds("**状态**: ok");
        assert_eq!(text, "状态: ok");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Bold,
                offset: 0,
                length: 2
            }]
        );
    }

    #[test]
    fn text_link_becomes_text_url() {
        let (text, entities) = kinds("[koipy](https://koipy.gitbook.io/koipy) 是免费软件");
        assert_eq!(text, "koipy 是免费软件");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::TextUrl {
                    url: "https://koipy.gitbook.io/koipy".to_string()
                },
                offset: 0,
                length: 5
            }]
        );
    }

    #[test]
    fn code_span_hides_inner_delims() {
        let (text, entities) = kinds("a `**not bold**` b");
        assert_eq!(text, "a **not bold** b");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Code,
                offset: 2,
                length: 12
            }]
        );
    }

    /// `**>` … `||` 是**可展开引用块**（`collapsed = true`），标记本身会被吃掉。
    #[test]
    fn expandable_blockquote_is_collapsed() {
        let (text, entities) = kinds("前\n**>第一行\n>第二行\n第三行||\n后");
        assert_eq!(text, "前\n第一行\n第二行\n第三行\n后");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Blockquote { collapsed: true },
                offset: 2,
                length: 11
            }]
        );
    }

    /// 只有 `**>` 没有 `||` 时，退化成一个**普通**引用块（原版的实际行为）。
    #[test]
    fn expandable_without_end_becomes_plain_blockquote() {
        let (text, entities) = kinds("**>开头双星号但结尾没有");
        assert_eq!(text, "开头双星号但结尾没有");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Blockquote { collapsed: false },
                offset: 0,
                length: 10
            }]
        );
    }

    #[test]
    fn single_line_blockquote() {
        let (text, entities) = kinds("> 引用一行\n普通一行");
        assert_eq!(text, "引用一行\n普通一行");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Blockquote { collapsed: false },
                offset: 0,
                length: 4
            }]
        );
    }

    /// 偏移量按 UTF-16 码元计（🇭🇰 是 4 个码元）。
    #[test]
    fn offsets_are_utf16_units() {
        let (text, entities) = kinds("**🇭🇰香港 01** 测试 🧬 done");
        assert_eq!(text, "🇭🇰香港 01 测试 🧬 done");
        assert_eq!(
            entities,
            vec![TextEntity {
                kind: EntityKind::Bold,
                offset: 0,
                length: 9
            }]
        );
    }

    /// 未闭合的定界符：标记被吃掉、但不产生实体（原版行为）。
    #[test]
    fn unclosed_bold_is_stripped_without_entity() {
        let (text, entities) = kinds("**只有开没有关");
        assert_eq!(text, "只有开没有关");
        assert!(entities.is_empty());
    }

    /// `<订阅链接>` 不是合法标签（标签名须以 ASCII 字母开头），原样保留。
    #[test]
    fn angle_brackets_with_cjk_are_kept() {
        let (text, entities) = kinds("使用方法1: /traffic <订阅链接>");
        assert_eq!(text, "使用方法1: /traffic <订阅链接>");
        assert!(entities.is_empty());
    }

    #[test]
    fn all_delims() {
        let (text, entities) = kinds("**b** __i__ --u-- ~~s~~ ||sp|| `c` ```py\npre\n```");
        assert_eq!(text, "b i u s sp c \npre");
        let kinds: Vec<EntityKind> = entities.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                EntityKind::Bold,
                EntityKind::Italic,
                EntityKind::Underline,
                EntityKind::Strike,
                EntityKind::Spoiler,
                EntityKind::Code,
                EntityKind::Pre {
                    language: "py".to_string()
                },
            ]
        );
    }
}
