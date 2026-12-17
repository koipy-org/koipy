//! Exports task results as images and video.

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
mod text;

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

/// Converts the canvas to RGB and applies optional inversion and palette reduction.
pub(crate) fn finalize_tail(canvas: &mut Canvas, invert: bool, compress: bool) {
    if invert {
        canvas.invert_rgb();
    }
    if compress {
        canvas.quantize_256();
    }
}

fn canvas_to_png(canvas: Canvas, radius: u32) -> Result<Rendered> {
    let size = canvas.size();
    Ok(Rendered {
        png: canvas.report_png(radius)?,
        size,
    })
}

impl KoiDraw {
    /// Renders and encodes a PNG report.
    pub fn render_png(&self) -> Result<Rendered> {
        let mut canvas = self.render()?;
        finalize_tail(&mut canvas, self.cfg.image.invert, self.cfg.image.compress);
        canvas_to_png(canvas, self.cfg.image.cornerRadius)
    }
}

impl ProDraw {
    /// Encodes the Pro report as a PNG without palette reduction.
    pub fn render_png(&self) -> Result<Rendered> {
        let mut canvas = self.render()?;
        finalize_tail(&mut canvas, self.inner.cfg.image.invert, false);
        canvas_to_png(canvas, self.cfg.image.cornerRadius)
    }
}

/// Allocates a unique millisecond label without blocking concurrent exports.
pub fn next_export_time() -> String {
    use chrono::{Local, NaiveDateTime, TimeDelta};
    use std::sync::Mutex;

    static LAST: Mutex<NaiveDateTime> = Mutex::new(NaiveDateTime::MIN);
    let now = Local::now().naive_local();
    let label = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        *last = now.max(*last + TimeDelta::milliseconds(1));
        *last
    };
    label.format("%Y-%m-%dT%H-%M-%S%.3f").to_string()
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

    use super::{next_export_time, sanitize_file_stem};

    #[test]
    fn concurrent_exports_have_unique_millisecond_labels() {
        let labels: std::collections::HashSet<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| (0..8).map(|_| next_export_time()).collect::<Vec<_>>()))
                .collect();
            workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
        });
        assert_eq!(labels.len(), 32);
        assert!(labels.iter().all(|s| s.len() == 23 && s.as_bytes()[19] == b'.'));
    }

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
