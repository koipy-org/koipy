//! 结果图导出：对应 Python `utils/export.py`（KoiDraw* / Topo*）。
//!
//! - [`config`]：`DrawConfig` / 语言文案 / `SlaveRequest` 视图
//! - [`data`]：列数据模型（标量 / 多后端嵌套）
//! - [`color`]：`getrgb` + `ColorResolver`（脚本样式背景）
//! - [`helper`]：`atof` / `count_continuous_elements`
//! - [`font`]：字体加载与文本度量（ab_glyph）
//! - [`emoji`]：emoji 分词（对齐 pilmoji）+ twemoji 本地源
//! - [`canvas`]：PIL 绘图原语的 Rust 对应实现
//! - [`koi_draw`]：KoiDraw / TopoInbound / TopoOutbound
//! - [`pro`]：KoiDrawPro / TopoInboundPro / TopoOutboundPro / TopoDraw / TopoDrawPro

pub mod anime;
pub mod canvas;
pub mod color;
pub mod config;
pub mod data;
pub mod delivery;
pub mod font;
pub mod helper;
pub mod koi_draw;
pub mod metrics_draw;
pub mod pro;

pub mod emoji;

pub use anime::{KoiAnimeDraw, build_ffmpeg_args};
pub use canvas::{Canvas, TextOpts};
pub use color::{ColorResolver, getrgb};
pub use config::{DrawConfig, DrawFilter, ExportLang, SlaveReqView};
pub use data::{CellValue, InfoTable};
pub use delivery::requires_document;
pub use emoji::{EmojiSource, OpenmojiLocalSource, TwemojiLocalSource, to_nodes};
pub use font::{KoiFont, TextMeter};
pub use koi_draw::{
    DEFAULT_DELAY_COLOR, DEFAULT_SPEED_COLOR, KoiDraw, KoiVariant, bisect_right, clock_emoji_now, local_tz_name,
    unlock_stats,
};
pub use pro::{ProDraw, ProVariant, TopoDraw, TopoDrawPro};

use crate::Result;

/// 渲染结果：图像字节与尺寸。
#[derive(Debug)]
pub struct Rendered {
    pub png: Vec<u8>,
    pub size: (u32, u32),
}

/// 对应各 `draw()` 尾部：`convert("RGB")` → invert → quantize。
/// 在 compose 之前对子图调用（TopoDraw 语义），或对成品调用。
pub(crate) fn finalize_tail(canvas: &mut Canvas, invert: bool, compress: bool) {
    if invert {
        canvas.invert_rgb();
    }
    if compress {
        canvas.quantize_256();
    }
}

/// 画布 → PNG 字节。
pub(crate) fn canvas_to_png(canvas: Canvas) -> Result<Rendered> {
    let size = canvas.size();
    let rgb = canvas.to_rgb();
    let mut buf = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| crate::Error::draw(format!("PNG 编码失败: {e}")))?;
    Ok(Rendered {
        png: buf.into_inner(),
        size,
    })
}

impl KoiDraw {
    /// 渲染并编码 PNG（对应 Python `KoiDraw.draw(writeable=...)`）。
    pub fn render_png(&self) -> Result<Rendered> {
        let mut canvas = self.render()?;
        finalize_tail(&mut canvas, self.cfg.image.invert, self.cfg.image.compress);
        canvas_to_png(canvas)
    }
}

impl ProDraw {
    /// 渲染并编码 PNG（Pro 系列无 quantize，对应 Python `KoiDrawPro.draw` 尾部）。
    pub fn render_png(&self) -> Result<Rendered> {
        let mut canvas = self.render()?;
        finalize_tail(&mut canvas, self.inner.cfg.image.invert, false);
        canvas_to_png(canvas)
    }
}

/// 对应 `get_export_time`：输出文件名用的时间标签
/// `%Y-%m-%dT%H-%M-%S.%f`（毫秒精度），`:` 替换为 `-`。
///
/// 原版还有「同一线程内相邻两次导出必须不同」的去重逻辑（必要时 sleep 1 秒），
/// 文件名层面这里用全局互斥 + 重复检测复刻同语义。
pub fn next_export_time() -> String {
    use std::sync::Mutex;
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let now_label = || {
        let s = chrono::Local::now().format("%Y-%m-%dT%H-%M-%S.%6f").to_string();
        // `%f` 是 6 位微秒，原版 [:-3] 截成毫秒
        s[..23].to_string()
    };
    let mut guard = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let mut label = now_label();
    while Some(label.as_str()) == guard.as_deref() {
        std::thread::sleep(std::time::Duration::from_secs(1));
        label = now_label();
    }
    *guard = Some(label.clone());
    label
}

/// 清洗文件名片段：把 Windows 非法字符替换为 `-`，并去掉末尾空格与点。
///
/// `site` 可来自规则名，可能含 `:` / `/` 等字符；直接拼进文件名会让落盘失败。
#[must_use]
pub fn sanitize_file_stem(input: &str) -> String {
    const MAX_STEM_BYTES: usize = 112;
    let cleaned: String = input
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{0000}'..='\u{001f}' => '-',
            _ => c,
        })
        .collect();
    let end = cleaned.floor_char_boundary(MAX_STEM_BYTES - 1);
    let trimmed = cleaned[..end].trim_end_matches([' ', '.']);
    if trimmed.is_empty() {
        return "unnamed".to_string();
    }
    let base = trimmed.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        return format!("_{trimmed}");
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::sanitize_file_stem;

    #[test]
    fn sanitize_replaces_windows_illegal_chars() {
        assert_eq!(sanitize_file_stem("sub:8080/path?x=1"), "sub-8080-path-x=1");
        assert_eq!(sanitize_file_stem("a<b>c\"d|e?f*g"), "a-b-c-d-e-f-g");
    }

    #[test]
    fn sanitize_trims_trailing_space_and_dot() {
        assert_eq!(sanitize_file_stem("site. "), "site");
        assert_eq!(sanitize_file_stem("  "), "unnamed");
    }

    #[test]
    fn sanitize_handles_reserved_names_and_long_unicode() {
        assert_eq!(sanitize_file_stem("  LpT9.test  "), "_LpT9.test");
        assert_eq!(sanitize_file_stem("NUL"), "_NUL");
        assert_eq!(sanitize_file_stem(&"节".repeat(100)), "节".repeat(37));
    }
}
