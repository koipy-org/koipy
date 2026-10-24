//! 翻页框架与按钮矩阵构建（对应 Python `selector.py` 的 `page_frame` /
//! `_build_content_keyboard` / `_build_callback_data`）与 `ConfigButtonLabel`。
//!
//! 全部为纯函数，输出已通过 Python oracle 差分
//! （`tests/fixtures/callback_baseline.json`）。原版的非显而易见行为
//! （64 字节溢出丢按钮但保留空行、页码双向钳制、`blank` 占位按钮等）如实复刻。

use koipy_core::localization::loc_button;

use super::callback_uri::{build_from_api, parse_qs_noblank, split_path_query};

/// Telegram callback_data 的 64 字节硬限制。
pub const CALLBACK_DATA_MAX_LENGTH: usize = 64;

/// `Invite.BLANK_BTN`：占位按钮的文本（8 个空格）。
pub const BLANK_BTN: &str = "        ";

/// 内联按钮（本地化后的可见文本 + callback 数据，或 URL 按钮）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineButton {
    pub text: String,
    pub callback_data: String,
    /// URL 按钮（对应原版 `IKB(text, url=...)`）；有值时忽略 `callback_data`。
    pub url: Option<String>,
}

impl InlineButton {
    /// `LocalizedInlineKeyboardButton`：可见文本经 `loc_button` 剥离颜色标记。
    pub fn localized(text: &str, callback_data: impl Into<String>) -> Self {
        let (visible, _style) = loc_button(text, &[]);
        Self {
            text: visible,
            callback_data: callback_data.into(),
            url: None,
        }
    }

    /// URL 按钮（邀请深链用）：没有 callback_data。
    pub fn url(text: &str, url: impl Into<String>) -> Self {
        let (visible, _style) = loc_button(text, &[]);
        Self {
            text: visible,
            callback_data: String::new(),
            url: Some(url.into()),
        }
    }

    /// 占位按钮（`blank`）。
    pub fn blank() -> Self {
        Self {
            text: BLANK_BTN.to_string(),
            callback_data: "blank".to_string(),
            url: None,
        }
    }
}

/// 构建单个 callback_data：支持 API 格式（`koipy:` URI）与传统拼接格式。
///
/// 原版行为的两个关键点：
/// - Api 带 query 时，`parse_qs` **不保留空白值**，所以 `/api/rule?name=` 落到
///   传统拼接（`/api/rule?name=foo`，无 scheme）；
/// - 以 `/` 结尾的路径型 Api 才走 `build_from_api`（产出带 scheme 的 URI）。
pub fn build_callback_data(contentprefix: &str, split: &str, call_ct: &str) -> String {
    if contentprefix.starts_with('/') {
        let (_path, query) = split_path_query(contentprefix);
        let qskeys = parse_qs_noblank(&query);
        if let Some(first_key) = qskeys.first() {
            return build_from_api(contentprefix, &[(first_key, call_ct)]);
        } else if contentprefix.ends_with('/') {
            return build_from_api(contentprefix, &[("value", call_ct)]);
        }
    }
    format!("{contentprefix}{split}{call_ct}")
}

/// 构建内容按钮矩阵；超过 64 字节的 callback 直接丢弃该按钮（原版行为）。
pub fn build_content_keyboard(
    content: &[String],
    contentprefix: &str,
    split: &str,
    start_idx: usize,
    end_idx: usize,
    column: usize,
    call_content: Option<&[String]>,
) -> Vec<Vec<InlineButton>> {
    let column = column.max(1);
    let mut content_keyboard: Vec<Vec<InlineButton>> = Vec::new();
    let mut temp_row: Vec<InlineButton> = Vec::new();
    let end = end_idx.min(content.len());
    for (i, c) in content[start_idx.min(end)..end].iter().enumerate() {
        if i % column == 0 && i != 0 {
            content_keyboard.push(temp_row.clone());
            temp_row.clear();
        }
        let call_ct = match call_content {
            None => c.as_str(),
            Some(cc) => cc.get(start_idx + i).map(String::as_str).unwrap_or(c.as_str()),
        };
        let call_d = build_callback_data(contentprefix, split, call_ct);
        // 原版用 Python len()（字符数）而非字节数——如实复刻。
        if call_d.chars().count() > CALLBACK_DATA_MAX_LENGTH {
            tracing::error!("按钮的回调数据过长，超过了：{call_ct}");
            continue;
        }
        temp_row.push(InlineButton::localized(c, call_d));
    }
    content_keyboard.push(temp_row);
    content_keyboard
}

/// 分页文案片段（从语言包取出的 6 个原始片段 + `page` 单位字）。
#[derive(Debug, Clone)]
pub struct PageLang {
    pub page: String,
    pub page1: String,
    pub page2: String,
    pub page3: String,
    pub page4: String,
    pub page5: String,
    pub page6: String,
}

impl PageLang {
    /// 从语言包加载（缺键时用空串，等价原版 dataclass 字段默认值）。
    pub fn from_pack(pack: &koipy_core::localization::LanguagePack) -> Self {
        let get = |key: &str| pack.get(key).unwrap_or("").to_string();
        Self {
            page: get("page"),
            page1: get("page1"),
            page2: get("page2"),
            page3: get("page3"),
            page4: get("page4"),
            page5: get("page5"),
            page6: get("page6"),
        }
    }
}

/// 翻页框架：返回「若干行内容按钮 + (上一页/页数预览/下一页)」的内联键盘。
///
/// `pageprefix` 为页面回调前缀；`contentprefix` 为内容回调前缀；
/// `split` 是传统拼接格式的分隔符；`call_content` 提供每个条目实际写入
/// callback 的值（缺省时用条目文本本身）。
#[allow(clippy::too_many_arguments)]
pub fn page_frame(
    page_lang: &PageLang,
    pageprefix: &str,
    contentprefix: &str,
    content: &[String],
    split: &str,
    page: i64,
    row: usize,
    column: usize,
    call_content: Option<&[String]>,
) -> Vec<Vec<InlineButton>> {
    let items_per_page = row.saturating_mul(column).max(1);
    let max_page = content.len().div_ceil(items_per_page).max(1) as i64;
    let page = page.clamp(1, max_page);
    let mp = max_page / 5 + 1;

    let pre_page_num = (page - 1).max(1);
    let next_page_num = (page + 1).min(max_page);
    let pre_page_num2 = (page - mp).max(1);
    let next_page_num2 = (page + mp).min(max_page);

    let loc = |text: &str| loc_button(text, &[]).0;
    let page_unit = loc(&page_lang.page);

    let (pre_page, next_page, pre_page2, next_page2) = if pageprefix.starts_with('/') {
        (
            InlineButton::localized(
                &page_lang.page1,
                build_from_api(pageprefix, &[("page", &pre_page_num.to_string())]),
            ),
            InlineButton::localized(
                &page_lang.page2,
                build_from_api(pageprefix, &[("page", &next_page_num.to_string())]),
            ),
            InlineButton::localized(
                &format!("{}{}{mp}{}", loc(&page_lang.page6), loc(&page_lang.page4), page_unit),
                build_from_api(pageprefix, &[("page", &pre_page_num2.to_string())]),
            ),
            InlineButton::localized(
                &format!("{}{mp}{}{}", loc(&page_lang.page3), page_unit, loc(&page_lang.page5)),
                build_from_api(pageprefix, &[("page", &next_page_num2.to_string())]),
            ),
        )
    } else {
        (
            InlineButton::localized(&page_lang.page1, format!("{pageprefix}{pre_page_num}")),
            InlineButton::localized(&page_lang.page2, format!("{pageprefix}{next_page_num}")),
            InlineButton::localized(
                &format!("{}{}{mp}{}", loc(&page_lang.page6), loc(&page_lang.page4), page_unit),
                format!("{pageprefix}{pre_page_num2}"),
            ),
            InlineButton::localized(
                &format!("{}{mp}{}{}", loc(&page_lang.page3), page_unit, loc(&page_lang.page5)),
                format!("{pageprefix}{next_page_num2}"),
            ),
        )
    };

    let preview = InlineButton::localized(&format!("{page}/{max_page}"), "blank");
    let blankbtn = InlineButton::blank();

    let pre_page = if page == 1 { blankbtn.clone() } else { pre_page };
    let next_page = if page == max_page { blankbtn.clone() } else { next_page };

    let start_idx = ((page - 1) as usize) * items_per_page;
    let end_idx = (page as usize) * items_per_page;
    let mut content_keyboard =
        build_content_keyboard(content, contentprefix, split, start_idx, end_idx, column, call_content);

    content_keyboard.push(vec![pre_page, preview, next_page]);
    if mp > 1 {
        content_keyboard.push(vec![pre_page2, blankbtn, next_page2]);
    }
    content_keyboard
}

/// 把 YAML 列表/字典条目渲染成可区分的按钮标签
/// （对应 Python `ConfigButtonLabel`）。
///
/// Telegram 对按钮文本同样有 64 个 UTF-16 单位的限制，与 callback_data 相同。
#[derive(Debug)]
pub struct ConfigButtonLabel;

impl ConfigButtonLabel {
    /// Telegram 上限（UTF-16 单位，与 Python len() 对 BMP 内字符一致）。
    pub const MAX_LENGTH: usize = 64;
    /// 主标签短于此长度时追加限定符。
    pub const SHORT_PRIMARY: usize = 12;
    pub const SEPARATOR: &'static str = " · ";
    pub const OMIT: char = '…';
    /// 主标签的键优先级。
    pub const PRIMARY_KEYS: &'static [&'static str] = &["name", "title", "comment", "id"];
    /// 仅用于区分过短主标签的键。
    pub const QUALIFIER_KEYS: &'static [&'static str] = &["id", "address"];

    /// 渲染第 `index` 项；`item` 是反序列化后的 YAML 值。
    pub fn render(index: usize, item: &serde_yaml::Value) -> String {
        let label = Self::describe(item);
        if label.is_empty() {
            return format!("#{index}");
        }
        Self::truncate(&label)
    }

    fn describe(item: &serde_yaml::Value) -> String {
        let Some(map) = item.as_mapping() else {
            return Self::stringify(item);
        };
        let (primary, key) = Self::first_match(map, Self::PRIMARY_KEYS, None);
        if !primary.is_empty() {
            if primary.chars().count() < Self::SHORT_PRIMARY {
                let (qualifier, _) = Self::first_match(map, Self::QUALIFIER_KEYS, key);
                if !qualifier.is_empty() {
                    return format!("{primary}{}{qualifier}", Self::SEPARATOR);
                }
            }
            return primary;
        }
        let (qualifier, _) = Self::first_match(map, Self::QUALIFIER_KEYS, None);
        qualifier
    }

    fn first_match(
        map: &serde_yaml::Mapping,
        keys: &'static [&'static str],
        skip: Option<&'static str>,
    ) -> (String, Option<&'static str>) {
        for key in keys {
            if Some(*key) == skip {
                continue;
            }
            let value = map
                .get(serde_yaml::Value::String((*key).to_string()))
                .map(Self::stringify)
                .unwrap_or_default();
            // 布尔与 None 几乎无信息量，不占用按钮宽度。
            if !value.is_empty() && value != "True" && value != "False" && value != "None" {
                return (value, Some(key));
            }
        }
        (String::new(), None)
    }

    fn stringify(value: &serde_yaml::Value) -> String {
        let raw = match value {
            serde_yaml::Value::Null => return String::new(),
            serde_yaml::Value::Bool(b) => b.to_string(),
            serde_yaml::Value::Number(n) => n.to_string(),
            serde_yaml::Value::String(s) => s.clone(),
            other => match serde_yaml::to_string(other) {
                Ok(s) => s.trim_end().to_string(),
                Err(_) => return String::new(),
            },
        };
        // 折叠换行与连续空白，让多行文本保持单行。
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn truncate(text: &str) -> String {
        let len = text.chars().count();
        if len <= Self::MAX_LENGTH {
            return text.to_string();
        }
        // 首尾都保留：尾部通常是唯一的标识（如 id）。
        // Python 侧按字符数计算：head = (64-1)//2 = 31，tail = 64-1-31 = 32。
        let head = (Self::MAX_LENGTH - 1) / 2;
        let tail = Self::MAX_LENGTH - 1 - head;
        let head_text: String = text.chars().take(head).collect();
        let tail_text: String = text.chars().skip(len - tail).collect();
        format!("{head_text}{}{tail_text}", Self::OMIT)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn lang() -> PageLang {
        PageLang {
            page: "页".to_string(),
            page1: "{c:primary}⬅️上一页{}".to_string(),
            page2: "{c:primary}下一页➡️{}".to_string(),
            page3: "{c:primary}前进{}".to_string(),
            page4: "{c:primary}后退{}".to_string(),
            page5: "{c:primary}➡️{}".to_string(),
            page6: "{c:primary}⬅️{}".to_string(),
        }
    }

    fn content(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("item{i}")).collect()
    }

    #[test]
    fn overflow_button_dropped_but_empty_row_kept() {
        // 与 oracle 的 pf_overflow 用例同型：长条目被丢弃，空行保留。
        let board = page_frame(
            &lang(),
            "/api/script/page/",
            "/api/script",
            &["x".repeat(80), "ok".to_string(), "y".repeat(60)],
            "",
            1,
            5,
            2,
            None,
        );
        let texts: Vec<Vec<&str>> = board
            .iter()
            .map(|row| row.iter().map(|b| b.text.as_str()).collect())
            .collect();
        assert_eq!(texts[0], vec!["ok"]);
        assert_eq!(texts[1], Vec::<&str>::new(), "i=2 触发折行产生的空行必须保留");
        assert_eq!(texts[2].len(), 3);
    }

    #[test]
    fn page_clamps_both_directions() {
        let board = page_frame(
            &lang(),
            "/api/script/page/",
            "/api/script",
            &content(20),
            "",
            99,
            5,
            2,
            None,
        );
        let last = &board[board.len() - 1];
        // 20 项 / 每页(5×2)=10 → max_page=2；page=99 钳制到 2/2，下一页变 blank
        assert_eq!(last[1].text, "2/2");
        assert_eq!(last[2].text, BLANK_BTN);

        let board = page_frame(
            &lang(),
            "/api/script/page/",
            "/api/script",
            &content(20),
            "",
            0,
            5,
            2,
            None,
        );
        let last = &board[board.len() - 1];
        assert_eq!(last[1].text, "1/2");
        assert_eq!(last[0].text, BLANK_BTN);
    }

    #[test]
    fn jump_row_appears_when_more_than_five_pages() {
        let board = page_frame(
            &lang(),
            "/api/script/page/",
            "/api/script",
            &content(60),
            "",
            7,
            5,
            2,
            None,
        );
        // max_page = 6 → mp = 2 → 内容 5 行 + 导航两行
        assert_eq!(board.len(), 7);
        let nav = &board[board.len() - 2];
        // 页码钳制到 6
        assert_eq!(nav[1].text, "6/6");
        let jump = &board[board.len() - 1];
        // 前进/后退2页（lang.page3+mp+page+page5 / page6+page4+mp+page）
        assert_eq!(jump[2].text, "前进2页➡️");
        assert_eq!(jump[0].text, "⬅️后退2页");
    }

    #[test]
    fn build_callback_data_matches_python() {
        assert_eq!(build_callback_data("/api/script", "", "✅ ping"), "/api/script✅ ping");
        // query 值为空白 → parse_qs 丢弃 → 传统拼接（无 scheme）
        assert_eq!(build_callback_data("/api/rule?name=", "", "foo"), "/api/rule?name=foo");
        assert_eq!(build_callback_data("/api/config?c=", "", "1"), "/api/config?c=1");
        // 尾斜杠路径型 → koipy: URI
        assert_eq!(
            build_callback_data("/api/script/page/", "", "3"),
            "koipy:/api/script/page/3"
        );
    }

    #[test]
    fn cbl_describe_priorities() {
        let item = serde_yaml::from_str::<serde_yaml::Value>("name: worker-1\nid: abc").unwrap_or_default();
        // primary 长度 8 < SHORT_PRIMARY(12) → 拼上 id 限定符
        assert_eq!(ConfigButtonLabel::render(0, &item), "worker-1 · abc");

        let item = serde_yaml::from_str::<serde_yaml::Value>("name: w\nid: id-xyz").unwrap_or_default();
        assert_eq!(ConfigButtonLabel::render(1, &item), "w · id-xyz");

        let item = serde_yaml::from_str::<serde_yaml::Value>("enable: true\nhidden: false").unwrap_or_default();
        assert_eq!(ConfigButtonLabel::render(3, &item), "#3");

        assert_eq!(ConfigButtonLabel::render(4, &serde_yaml::Value::Null), "#4");

        let item = serde_yaml::from_str::<serde_yaml::Value>("name: a\n  b: c").unwrap_or_default();
        let _ = item;
    }

    #[test]
    fn cbl_truncates_long_text() {
        let item = serde_yaml::Value::String("z".repeat(100));
        let rendered = ConfigButtonLabel::render(6, &item);
        assert_eq!(rendered.chars().count(), 64);
        assert!(rendered.contains('…'));
    }
}
