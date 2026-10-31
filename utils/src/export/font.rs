//! 字体加载与文本度量：对应 `ImageFont.truetype` + `draw.textlength`（Basic 布局）。

use std::path::Path;

use ab_glyph::{Font, FontVec, GlyphId, PxScaleFont, ScaleFont};

use crate::{Error, Result};

/// 文本度量抽象。
///
/// 布局计算全部经由该 trait，差分测试可注入「Python PIL 量得的宽度」
/// 来逐值比对布局公式，而不依赖栅格差异。
pub trait TextMeter {
    /// 对应 `KoiDraw.text_width`：`int(draw.textlength(text))`。
    fn text_width(&self, text: &str) -> i64;

    /// `font.size`（即 frontsize）。
    fn font_size(&self) -> i64;
}

/// ab_glyph 字体（OTF/TTF），持有完整字体数据。
#[derive(Debug)]
pub struct KoiFont {
    font: FontVec,
    data: Vec<u8>,
    size: i64,
}

impl KoiFont {
    fn from_font_vec(font: FontVec, data: Vec<u8>, size: i64) -> Self {
        Self { font, data, size }
    }

    /// 对应 `ImageFont.truetype(path, size)`。失败时返回错误
    /// （原版回退到 PIL 位图默认字体，属于配置错误场景，这里显式报错）。
    pub fn load(path: impl AsRef<Path>, size: i64) -> Result<Self> {
        let data = std::fs::read(path.as_ref()).map_err(|e| Error::io(path.as_ref().to_path_buf(), e))?;
        let font = FontVec::try_from_vec(data.clone()).map_err(|e| Error::draw(format!("字体加载失败: {e}")))?;
        Ok(Self::from_font_vec(font, data, size))
    }

    /// 加载内存字体。
    pub fn from_bytes(data: Vec<u8>, size: i64) -> Result<Self> {
        let font = FontVec::try_from_vec(data.clone()).map_err(|e| Error::draw(format!("字体加载失败: {e}")))?;
        Ok(Self::from_font_vec(font, data, size))
    }

    /// 缩放视图（生命周期绑定到 `&self`）。
    ///
    /// ⚠️ 这里**不能**直接 `font.as_scaled(size)`：ab_glyph 的 [`PxScale`] 语义是
    /// 「ascent + descent 的总高度」，而 PIL/FreeType 的 `size`（`ImageFont.truetype(f, size)`）
    /// 是 **em 方框的像素高度**。两者差一个 `height_unscaled / units_per_em` 系数
    /// （本字体 hhea 1060/-340、unitsPerEm 1000 → 1.4 倍）。
    ///
    /// 用 `as_scaled(size)` 的实际后果（实测）：
    /// - 字形只按 38/1400 缩放 → em 只有 27px，比原版小 28.6%（整图宽度 1056 vs 1497）；
    /// - `ascent()` 只有 28.8px（PIL 41px）→ baseline 偏上约 12px，
    ///   表格里文字看着「贴着上半行、不居中」（FIX-009）。
    ///
    /// 因此按 PIL 语义换算：`scale = size × height_unscaled / units_per_em`。
    pub fn scaled(&self) -> PxScaleFont<&FontVec> {
        let units_per_em = self.font.units_per_em().unwrap_or(1000.0);
        let height = self.font.height_unscaled();
        let px = if units_per_em > 0.0 && height > 0.0 {
            self.size as f32 * height / units_per_em
        } else {
            self.size as f32
        };
        PxScaleFont {
            font: &self.font,
            scale: ab_glyph::PxScale::from(px),
        }
    }

    /// 对应 `font.getbbox(text)` 的 `(x1, y1)`（右/下边界，原版直接当宽高用）。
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

    /// 对应 `font.getlength` 的浮点值（逐字符 advance 求和，Basic 布局无 kerning）。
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

    /// 原始字体字节（供派生字号的水印字体等复用）。
    pub fn raw_bytes(&self) -> &[u8] {
        &self.data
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

    /// 回归（FIX-009）：`size` 必须按 **PIL 的 em 语义**缩放。
    ///
    /// `as_scaled(size)` 是 ab_glyph 的「ascent+descent 高度」语义，本字体
    /// （hhea 1060/-340，unitsPerEm 1000）会让字形只有 71.4% 大、ascent 只有 28.8px，
    /// 于是整图偏窄、文字偏上（表格里看着不居中）。
    #[test]
    fn scaled_matches_pil_em_semantics() {
        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        let scaled = font.scaled();
        // 基准值来自原版：`ImageFont.truetype(f, 38).getmetrics() == (41, 13)`
        // （FreeType 会把 40.28 / 12.92 四舍五入到整数像素）。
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
