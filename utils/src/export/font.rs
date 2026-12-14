//! Loads fonts and measures report text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::{Font, FontVec, GlyphId, PxScaleFont, ScaleFont};

use crate::{Error, Result};

/// 已解析字体 + 原始字节（供 `raw_bytes` / `with_size` 复用）。
type FontEntry = (Arc<FontVec>, Arc<Vec<u8>>);
/// 路径 → 已解析字体。
type FontCache = HashMap<PathBuf, FontEntry>;

/// Shares parsed fonts across report renders.
static FONT_CACHE: OnceLock<Mutex<FontCache>> = OnceLock::new();

/// Measures text for layout calculations.
pub trait TextMeter {
    /// Returns the width of rendered text.
    fn text_width(&self, text: &str) -> i64;

    /// `font.size`（即 frontsize）。
    fn font_size(&self) -> i64;
}

/// ab_glyph 字体（OTF/TTF），持有完整字体数据。
///
/// `Clone` 只复制两个 `Arc` 和一个 `i64` —— 派生字号 / 复用度量器时不再重复
/// 解析字体，也不再复制 7.3 MB 的原始字节。
#[derive(Debug, Clone)]
pub struct KoiFont {
    font: Arc<FontVec>,
    data: Arc<Vec<u8>>,
    size: i64,
}

impl KoiFont {
    fn from_font_vec(font: FontVec, data: Vec<u8>, size: i64) -> Self {
        Self {
            font: Arc::new(font),
            data: Arc::new(data),
            size,
        }
    }

    /// Loads the requested font.
    pub fn load(path: impl AsRef<Path>, size: i64) -> Result<Self> {
        let path = path.as_ref();
        let cache = FONT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((font, data)) = guard.get(path) {
                return Ok(Self {
                    font: Arc::clone(font),
                    data: Arc::clone(data),
                    size,
                });
            }
        }
        let data = std::fs::read(path).map_err(|e| Error::io(path.to_path_buf(), e))?;
        let font = FontVec::try_from_vec(data.clone()).map_err(|e| Error::draw(format!("字体加载失败: {e}")))?;
        let font = Arc::new(font);
        let data = Arc::new(data);
        let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(path.to_path_buf(), (Arc::clone(&font), Arc::clone(&data)));
        Ok(Self { font, data, size })
    }

    /// 加载内存字体。
    pub fn from_bytes(data: Vec<u8>, size: i64) -> Result<Self> {
        let font = FontVec::try_from_vec(data.clone()).map_err(|e| Error::draw(format!("字体加载失败: {e}")))?;
        Ok(Self::from_font_vec(font, data, size))
    }

    /// Scales the font to the requested size.
    pub fn scaled(&self) -> PxScaleFont<&FontVec> {
        let units_per_em = self.font.units_per_em().unwrap_or(1000.0);
        let height = self.font.height_unscaled();
        let px = if units_per_em > 0.0 && height > 0.0 {
            self.size as f32 * height / units_per_em
        } else {
            self.size as f32
        };
        PxScaleFont {
            font: self.font.as_ref(),
            scale: ab_glyph::PxScale::from(px),
        }
    }

    /// Returns the right and bottom edges of the text bounds.
    pub fn text_bbox_bottom_right(&self, text: &str) -> (i64, i64) {
        let scaled = self.scaled();
        let mut pen = 0.0f32;
        let mut right = 0.0f32;
        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            if let Some(outlined) = scaled.outline_glyph(scaled.scaled_glyph(ch)) {
                let bounds = outlined.px_bounds();
                right = right.max(pen + bounds.max.x);
            }
            pen += scaled.h_advance(gid);
        }
        let bottom = scaled.ascent() - scaled.descent();
        (right as i64, bottom as i64)
    }

    /// Measures text advance with fractional precision.
    pub fn text_length_f(&self, text: &str) -> f64 {
        let scaled = self.scaled();
        let mut total = 0.0f64;
        for ch in text.chars() {
            total += scaled.h_advance(scaled.glyph_id(ch)) as f64;
        }
        total
    }

    pub fn glyph_id(&self, ch: char) -> GlyphId {
        self.font.glyph_id(ch)
    }

    /// 原始字体字节（供外部自行构造派生字体时使用；内部复用请走 [`Self::with_size`]）。
    pub fn raw_bytes(&self) -> &[u8] {
        self.data.as_slice()
    }

    /// 派生一个不同字号的视图，共享字体数据与解析结果（水印等场景）。
    pub fn with_size(&self, size: i64) -> Self {
        Self {
            font: Arc::clone(&self.font),
            data: Arc::clone(&self.data),
            size,
        }
    }

    pub fn size(&self) -> i64 {
        self.size
    }
}

impl TextMeter for KoiFont {
    fn text_width(&self, text: &str) -> i64 {
        self.text_length_f(text) as i64
    }

    fn font_size(&self) -> i64 {
        self.size
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    const FONT: &[u8] = include_bytes!("../../../resources/alibaba-Regular.otf");

    /// Checks that the requested size scales the font's em square.
    #[test]
    fn scaled_matches_pil_em_semantics() {
        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        let scaled = font.scaled();
        assert!(
            (scaled.ascent() - 41.0).abs() <= 1.0,
            "ascent 应≈41（PIL），实际 {}",
            scaled.ascent()
        );
        assert!(
            (scaled.descent() + 13.0).abs() <= 1.0,
            "descent 应≈-13（PIL），实际 {}",
            scaled.descent()
        );
        // 全角 CJK 的 advance = 1em = size。
        let adv = scaled.h_advance(scaled.glyph_id('中'));
        assert!((adv - 38.0).abs() <= 1.0, "CJK advance 应≈38，实际 {adv}");
    }

    #[test]
    fn loads_and_measures() {
        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        let w_cjk = font.text_width("节点名称");
        let w_ascii = font.text_width("HTTP");
        assert!(w_cjk > 100, "CJK width {w_cjk}");
        assert!(w_ascii > 40 && w_ascii < 200, "ASCII width {w_ascii}");
        assert_eq!(font.font_size(), 38);
        // 同字符串度量稳定
        assert_eq!(font.text_width("节点名称"), w_cjk);
    }
}
