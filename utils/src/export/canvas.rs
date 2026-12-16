//! Provides image compositing, shapes, and text for report rendering.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use ab_glyph::ScaleFont;
use image::{Rgba, RgbaImage};

use crate::Result;
use crate::export::emoji::{EmojiSource, to_nodes};
use crate::export::font::{KoiFont, TextMeter};

/// Caches decoded images by path and resized copies by dimensions.
static IMAGE_ASSETS: OnceLock<Mutex<HashMap<PathBuf, Arc<ImageAsset>>>> = OnceLock::new();

/// 一张已解码资源；`variants` 按目标尺寸记忆化缩放结果。
#[derive(Debug)]
pub(crate) struct ImageAsset {
    pub(crate) original: RgbaImage,
    variants: Mutex<HashMap<(u32, u32), Arc<RgbaImage>>>,
}

/// 取（并缓存）解码后的原图。失败返回 `None`，不写缓存。
pub(crate) fn image_asset(path: &Path) -> Option<Arc<ImageAsset>> {
    let cache = IMAGE_ASSETS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = guard.get(path) {
            return Some(Arc::clone(hit));
        }
    }
    // 未命中时先放锁再解码，避免一次慢 I/O 阻塞其它并发出图任务。
    let decoded = image::ImageReader::open(path)
        .and_then(|r| {
            r.decode()
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        })
        .ok()?;
    let asset = Arc::new(ImageAsset {
        original: decoded.into_rgba8(),
        variants: Mutex::new(HashMap::new()),
    });
    let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(path.to_path_buf(), Arc::clone(&asset));
    Some(asset)
}

/// Retrieves a resized copy of a drawing asset.
pub(crate) fn resized_asset(asset: &Arc<ImageAsset>, w: u32, h: u32) -> Arc<RgbaImage> {
    let key = (w.max(1), h.max(1));
    {
        let guard = asset.variants.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = guard.get(&key) {
            return Arc::clone(hit);
        }
    }
    let resized = Arc::new(image::imageops::resize(
        &asset.original,
        key.0,
        key.1,
        image::imageops::FilterType::CatmullRom,
    ));
    let mut guard = asset.variants.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(key, Arc::clone(&resized));
    resized
}

/// Emoji rendering options for text on the canvas.
#[derive(Debug, Clone)]
pub struct TextOpts<'a> {
    /// Resolves the emoji provider for drawing text.
    pub emoji_source: Option<&'a EmojiSource>,
    /// `emoji_position_offset`。
    pub emoji_offset: (i64, i64),
    /// `invert_color`：emoji 先做 RGB 反色再**不带掩码**粘贴。
    pub invert_emoji: bool,
    /// `frame_index >= 0` 时按帧给文本逐字符上彩虹色。
    pub frame_index: i64,
    /// `spacing`（多行行距，默认 4）。
    pub spacing: i64,
}

impl Default for TextOpts<'_> {
    fn default() -> Self {
        Self {
            emoji_source: None,
            emoji_offset: (0, 0),
            invert_emoji: false,
            frame_index: -1,
            spacing: 4,
        }
    }
}

#[derive(Debug)]
pub struct Canvas {
    img: RgbaImage,
    glyphs: GlyphCache,
}

/// Reuses exact subpixel coverage for recurring glyphs within one report.
#[derive(Debug, Default)]
struct GlyphCache {
    face: Weak<ab_glyph::FontVec>,
    size: i64,
    masks: HashMap<(ab_glyph::GlyphId, u32, u32), GlyphMask>,
    bytes: usize,
}

#[derive(Debug)]
struct GlyphMask {
    dx: i64,
    dy: i64,
    pixels: Vec<(u16, u16, f32)>,
}

impl GlyphCache {
    const MAX_BYTES: usize = 1024 * 1024;
    const MAX_ENTRIES: usize = 256;

    fn select_font(&mut self, font: &KoiFont) {
        if self.size != font.size() || self.face.as_ptr() != Arc::as_ptr(font.face()) {
            self.masks.clear();
            self.bytes = 0;
            self.size = font.size();
            self.face = Arc::downgrade(font.face());
        }
    }
}

fn gradient_row(start: [u8; 3], end: [u8; 3], y: u32, h: u32) -> [u8; 3] {
    let t = y as f32 / h as f32;
    std::array::from_fn(|i| (start[i] as f32 + (end[i] as f32 - start[i] as f32) * t) as i64 as u8)
}

fn blend_channel(dst: u8, src: u8, cov: f32) -> u8 {
    (src as f32 * cov + dst as f32 * (1.0 - cov)).round().clamp(0.0, 255.0) as u8
}

/// 裁剪出 src 贴到 dst 上的可见矩形（半开区间）；完全在画布外时返回 `None`。
#[inline]
fn clip_rect(dst_w: i64, dst_h: i64, src_w: i64, src_h: i64, x: i64, y: i64) -> Option<(i64, i64, i64, i64)> {
    let (x0, x1) = (x.max(0), (x + src_w).min(dst_w));
    let (y0, y1) = (y.max(0), (y + src_h).min(dst_h));
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0, x1, y0, y1))
    }
}

/// RGBA 图像的一行字节切片（4 字节/像素）；调用方保证 `x0..x1` 已裁剪。
#[inline]
fn row_ref(img: &RgbaImage, y: u32, x0: usize, x1: usize) -> &[u8] {
    let stride = img.width() as usize * 4;
    let raw: &[u8] = img;
    &raw[y as usize * stride + x0 * 4..y as usize * stride + x1 * 4]
}

/// RGBA 图像的一行可变字节切片（4 字节/像素）；调用方保证 `x0..x1` 已裁剪。
#[inline]
fn row_mut(img: &mut RgbaImage, y: u32, x0: usize, x1: usize) -> &mut [u8] {
    let stride = img.width() as usize * 4;
    let raw: &mut [u8] = img;
    &mut raw[y as usize * stride + x0 * 4..y as usize * stride + x1 * 4]
}

/// Computes the rainbow color for an animation frame.
pub fn frame_color(frame_idx: i64, chr_idx: usize) -> [u8; 3] {
    let hue_offset = (frame_idx * 6 - chr_idx as i64 * 30).rem_euclid(360);
    let hue = hue_offset as f64 / 360.0;
    let saturation = 0.8f64;
    let value = 0.9f64;
    let i = (hue * 6.0).floor() as i32;
    let f = hue * 6.0 - i as f64;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - f * saturation);
    let t = value * (1.0 - (1.0 - f) * saturation);
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

impl Canvas {
    pub fn new(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut img = RgbaImage::new(width.max(1), height.max(1));
        if rgba == [rgba[0]; 4] {
            if rgba[0] != 0 {
                img.as_mut().fill(rgba[0]);
            }
        } else {
            img.as_mut().as_chunks_mut::<4>().0.fill(rgba);
        }
        Self::from_image(img)
    }

    pub fn from_image(img: RgbaImage) -> Self {
        Self {
            img,
            glyphs: GlyphCache::default(),
        }
    }

    pub fn width(&self) -> u32 {
        self.img.width()
    }

    pub fn height(&self) -> u32 {
        self.img.height()
    }

    pub fn size(&self) -> (u32, u32) {
        (self.img.width(), self.img.height())
    }

    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        self.img.get_pixel(x, y).0
    }

    pub fn into_image(self) -> RgbaImage {
        self.img
    }

    /// Pastes an image at the specified position.
    pub fn paste(&mut self, src: &RgbaImage, x: i64, y: i64) {
        let (dw, dh) = (self.img.width() as i64, self.img.height() as i64);
        let (sw, sh) = (src.width() as i64, src.height() as i64);
        let Some((x0, x1, y0, y1)) = clip_rect(dw, dh, sw, sh, x, y) else {
            return;
        };
        let (sx0, sx1) = ((x0 - x) as usize, (x1 - x) as usize);
        for dy in y0..y1 {
            let sy = (dy - y) as u32;
            let s = row_ref(src, sy, sx0, sx1);
            let d = row_mut(&mut self.img, dy as u32, x0 as usize, x1 as usize);
            d.copy_from_slice(s);
        }
    }

    /// Blends source colors using the image mask while preserving destination alpha.
    pub fn paste_masked(&mut self, src: &RgbaImage, x: i64, y: i64) {
        let (dw, dh) = (self.img.width() as i64, self.img.height() as i64);
        let (sw, sh) = (src.width() as i64, src.height() as i64);
        let Some((x0, x1, y0, y1)) = clip_rect(dw, dh, sw, sh, x, y) else {
            return;
        };
        let (sx0, sx1) = ((x0 - x) as usize, (x1 - x) as usize);
        for dy in y0..y1 {
            let sy = (dy - y) as u32;
            let s = row_ref(src, sy, sx0, sx1);
            let d = row_mut(&mut self.img, dy as u32, x0 as usize, x1 as usize);
            let (s_chunks, _) = s.as_chunks::<4>();
            let (d_chunks, _) = d.as_chunks_mut::<4>();
            for (sp, dp) in s_chunks.iter().zip(d_chunks.iter_mut()) {
                let cov = sp[3] as f32 / 255.0;
                if cov <= 0.0 {
                    continue;
                }
                for c in 0..3 {
                    dp[c] = blend_channel(dp[c], sp[c], cov);
                }
            }
        }
    }

    /// Composites an image over the canvas using alpha blending.
    pub fn alpha_composite(&mut self, src: &RgbaImage, x: i64, y: i64) {
        image::imageops::overlay(&mut self.img, src, x, y);
    }

    /// Checks whether text is one of the health report status markers.
    pub fn is_health_status(text: &str) -> bool {
        matches!(text, "🟩" | "🟨" | "🟧" | "🧊" | "❌" | "🔴" | "⚠️" | "⚠" | "⏳")
    }

    /// Draws health status markers without external emoji assets.
    pub fn draw_health_status(&mut self, x: i64, y: i64, status: &str, size: i64) -> bool {
        if !Self::is_health_status(status) {
            return false;
        }
        let size = size.clamp(12, 96);
        let glyph = (size * 2 / 3).max(8);
        let left = x + (size - glyph) / 2;
        let top = y + 6 + (size - glyph) / 2;
        let center = left + glyph / 2;
        let color = match status {
            "🟩" => [83, 173, 85],
            "🟨" => [245, 190, 45],
            "🟧" => [244, 145, 52],
            "🧊" => [71, 171, 212],
            "❌" => [232, 55, 69],
            "🔴" => [225, 48, 65],
            "⚠️" | "⚠" => [244, 174, 35],
            _ => [224, 139, 43],
        };
        let thickness = (glyph / 7).max(2);
        match status {
            "🟩" | "🟨" | "🟧" => self.fill_rect(left, top, glyph, glyph, color, 255),
            "🔴" => {
                let radius = glyph / 2;
                for dy in -radius..=radius {
                    let dx = ((radius * radius - dy * dy).max(0) as f64).sqrt() as i64;
                    self.fill_rect(center - dx, top + radius + dy, dx * 2 + 1, 1, color, 255);
                }
            }
            "❌" => {
                let inset = glyph / 5;
                self.line(
                    left + inset,
                    top + inset,
                    left + glyph - 1 - inset,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
                self.line(
                    left + glyph - 1 - inset,
                    top + inset,
                    left + inset,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
            }
            "⚠️" | "⚠" => {
                for row in 0..glyph {
                    let half = (row * glyph / 2) / glyph;
                    let width = half * 2 + 1;
                    self.fill_rect(center - half, top + glyph - 1 - row, width, 1, color, 255);
                }
                let mark = [105, 75, 28];
                self.fill_rect(center - thickness / 2, top + glyph / 3, thickness, glyph / 4, mark, 255);
                self.fill_rect(
                    center - thickness / 2,
                    top + glyph * 2 / 3,
                    thickness,
                    thickness,
                    mark,
                    255,
                );
            }
            "🧊" => {
                let mid_y = top + glyph / 2;
                let inset = glyph / 7;
                self.line(center, top + inset, center, top + glyph - 1 - inset, thickness, color);
                self.line(left + inset, mid_y, left + glyph - 1 - inset, mid_y, thickness, color);
                self.line(
                    left + inset + 1,
                    top + inset,
                    left + glyph - 2,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
                self.line(
                    left + glyph - 2,
                    top + inset,
                    left + inset + 1,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
            }
            _ => {
                let inset = glyph / 5;
                self.line(left + inset, top + inset, center, top + glyph / 2, thickness, color);
                self.line(
                    left + glyph - 1 - inset,
                    top + inset,
                    center,
                    top + glyph / 2,
                    thickness,
                    color,
                );
                self.line(
                    center,
                    top + glyph / 2,
                    left + inset,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
                self.line(
                    center,
                    top + glyph / 2,
                    left + glyph - 1 - inset,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
                self.line(
                    left + inset,
                    top + inset,
                    left + glyph - 1 - inset,
                    top + inset,
                    thickness,
                    color,
                );
                self.line(
                    left + inset,
                    top + glyph - 1 - inset,
                    left + glyph - 1 - inset,
                    top + glyph - 1 - inset,
                    thickness,
                    color,
                );
            }
        }
        true
    }

    /// Fills a rectangular region.
    pub fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, rgb: [u8; 3], alpha: u8) {
        let (dw, dh) = (self.img.width() as i64, self.img.height() as i64);
        let Some((x0, x1, y0, y1)) = clip_rect(dw, dh, w, h, x, y) else {
            return;
        };
        let px = [rgb[0], rgb[1], rgb[2], alpha];
        for dy in y0..y1 {
            let d = row_mut(&mut self.img, dy as u32, x0 as usize, x1 as usize);
            d.as_chunks_mut::<4>().0.fill(px);
        }
    }

    /// Draws a line between two points.
    pub fn line(&mut self, x1: i64, y1: i64, x2: i64, y2: i64, width: i64, rgb: [u8; 3]) {
        let width = width.max(1);
        if y1 == y2 {
            // 横线：行覆盖 [y - (w-1)/2, y + w/2]，整块走批量行写。
            let lo = y1 - (width - 1) / 2;
            let hi = y1 + width / 2;
            let (xa, xb) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
            self.fill_rect(xa, lo, xb - xa + 1, hi - lo + 1, rgb, 255);
        } else if x1 == x2 {
            let lo = x1 - (width - 1) / 2;
            let hi = x1 + width / 2;
            let (ya, yb) = if y1 <= y2 { (y1, y2) } else { (y2, y1) };
            self.fill_rect(lo, ya, hi - lo + 1, yb - ya + 1, rgb, 255);
        } else {
            let steps = (x2 - x1).abs().max((y2 - y1).abs()).max(1);
            for i in 0..=steps {
                let x = x1 + (x2 - x1) * i / steps;
                let y = y1 + (y2 - y1) * i / steps;
                for wy in 0..width {
                    self.put(x, y + wy, rgb, 255);
                }
            }
        }
    }

    fn put(&mut self, x: i64, y: i64, rgb: [u8; 3], alpha: u8) {
        let (w, h) = (self.img.width() as i64, self.img.height() as i64);
        if x < 0 || y < 0 || x >= w || y >= h {
            return;
        }
        self.img
            .put_pixel(x as u32, y as u32, Rgba([rgb[0], rgb[1], rgb[2], alpha]));
    }

    /// Creates a solid color block.
    pub fn color_block(w: i64, h: i64, rgb: [u8; 3]) -> RgbaImage {
        let w = w.max(0) as u32;
        let h = h.max(0) as u32;
        RgbaImage::from_pixel(w, h, Rgba([rgb[0], rgb[1], rgb[2], 255]))
    }

    /// Creates a gradient or an opaque solid block when gradients are disabled.
    pub fn c_block_grad(w: i64, h: i64, start: [u8; 3], end: [u8; 3], alpha: u8, enable_grad: bool) -> RgbaImage {
        if !enable_grad {
            return Self::color_block(w, h, start);
        }
        Self::gradient_block(w, h, start, end, alpha)
    }

    /// Composites a colored block onto the canvas.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_block(
        &mut self,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
        start: [u8; 3],
        end: [u8; 3],
        alpha: u8,
        enable_grad: bool,
    ) {
        if enable_grad && alpha == 255 {
            let from = y.saturating_neg().clamp(0, h.max(0));
            let to = h.min(i64::from(self.height()).saturating_sub(y));
            for row in from..to {
                let rgb = gradient_row(start, end, row as u32, h as u32);
                self.fill_rect(x, y + row, w, 1, rgb, 255);
            }
        } else if enable_grad {
            let block = Self::gradient_block(w, h, start, end, alpha);
            self.alpha_composite(&block, x, y);
        } else {
            self.fill_rect(x, y, w, h, start, 255);
        }
    }

    /// 垂直线性渐变色块（`c_block_grad` 在 `enable_grad=true` 时的实现）。
    pub fn gradient_block(w: i64, h: i64, start: [u8; 3], end: [u8; 3], alpha: u8) -> RgbaImage {
        let w = w.max(0) as u32;
        let h = h.max(0) as u32;
        let mut img = RgbaImage::new(w, h);
        if h == 0 || w == 0 {
            return img;
        }
        for y in 0..h {
            let [r, g, b] = gradient_row(start, end, y, h);
            let px = [r, g, b, alpha];
            let row = row_mut(&mut img, y, 0, w as usize);
            for p in row.as_chunks_mut::<4>().0 {
                p.copy_from_slice(&px);
            }
        }
        img
    }

    /// Draws text on the canvas.
    pub fn draw_text(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont, opts: &TextOpts) {
        let scaled = font.scaled();
        let ascent = scaled.ascent();
        let font_size = font.size();
        let animated = opts.frame_index >= 0;
        if !animated && text.is_ascii() && !text.contains('\n') {
            self.draw_str(x, y, text.strip_suffix('\r').unwrap_or(text), fill, font, ascent);
            return;
        }

        let mut pen_y = y;
        for line in to_nodes(text) {
            let mut pen_x = x;
            for node in line {
                let text_width = font.text_width(&node.content);
                if !node.is_emoji {
                    if animated {
                        for (idx, ch) in node.content.chars().enumerate() {
                            let rgb = frame_color(opts.frame_index, idx);
                            self.draw_char(pen_x, pen_y, ch, rgb, font, ascent);
                            pen_x += scaled.h_advance(scaled.glyph_id(ch)) as i64;
                        }
                    } else {
                        self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                        pen_x += text_width;
                    }
                    continue;
                }

                // emoji node
                let mut stream_path = None;
                if let Some(source) = opts.emoji_source {
                    stream_path = source.get_file_path(&node.content);
                }

                let Some(path) = stream_path else {
                    self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                    pen_x += text_width;
                    continue;
                };

                let Some(asset) = image_asset(&path) else {
                    self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                    pen_x += text_width;
                    continue;
                };

                let width = (1.0f32 * font_size as f32) as i64; // emoji_scale_factor 恒为 1
                let size_w = width.max(1) as u32;
                let size_h = ((asset.original.height() as f32 / asset.original.width().max(1) as f32) * size_w as f32)
                    .ceil() as u32;
                let bitmap = resized_asset(&asset, size_w, size_h);

                let (ox, oy) = opts.emoji_offset;
                if opts.invert_emoji {
                    // Invert a copy to avoid changing the cached image.
                    let mut inverted = bitmap.as_ref().clone();
                    for px in inverted.pixels_mut() {
                        px.0[0] = 255 - px.0[0];
                        px.0[1] = 255 - px.0[1];
                        px.0[2] = 255 - px.0[2];
                    }
                    self.paste(&inverted, pen_x + ox, pen_y + oy);
                } else {
                    self.paste_masked(bitmap.as_ref(), pen_x + ox, pen_y + oy);
                }
                pen_x += width;
            }
            pen_y += opts.spacing + font_size;
        }
    }

    /// Draws the entire string without splitting out emoji.
    pub fn draw_str(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont, ascent: f32) {
        self.glyphs.select_font(font);
        let scaled = font.scaled();
        let mut pen_x = x as f32;
        let baseline = y as f32 + ascent;
        let (w, h) = (i64::from(self.width()), i64::from(self.height()));
        let mut blend = |x: i64, y: i64, c: f32| {
            if x < 0 || y < 0 || x >= w || y >= h {
                return;
            }
            let d = self.img.get_pixel_mut(x as u32, y as u32);
            if c == 1.0 {
                d.0[..3].copy_from_slice(&fill);
            } else {
                for (dc, fc) in d.0.iter_mut().zip(fill) {
                    *dc = blend_channel(*dc, fc, c);
                }
            }
        };
        for ch in text.chars() {
            let mut glyph = scaled.scaled_glyph(ch);
            let gid = glyph.id;
            glyph.position = ab_glyph::point(pen_x, baseline);
            let key = (gid, pen_x.fract().to_bits(), baseline.fract().to_bits());
            // Avoid translating masks beyond the exact integer range of f32.
            const LIMIT: f32 = (1 << 23) as f32;
            let position_ok = pen_x.abs() < LIMIT && baseline.abs() < LIMIT;
            if position_ok && let Some(mask) = self.glyphs.masks.get(&key) {
                let ox = pen_x as i64 + mask.dx;
                let oy = baseline as i64 + mask.dy;
                for &(gx, gy, c) in &mask.pixels {
                    blend(ox + i64::from(gx), oy + i64::from(gy), c);
                }
            } else if let Some(outlined) = scaled.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let ox = bounds.min.x as i64;
                let oy = bounds.min.y as i64;
                let cache = position_ok
                    && self.glyphs.bytes < GlyphCache::MAX_BYTES
                    && self.glyphs.masks.len() < GlyphCache::MAX_ENTRIES
                    && bounds.width() <= 96.0
                    && bounds.height() <= 96.0;
                let mut pixels = Vec::new();
                outlined.draw(|gx, gy, c| {
                    if c > 0.0 {
                        if cache {
                            pixels.push((gx as u16, gy as u16, c));
                        }
                        blend(ox + i64::from(gx), oy + i64::from(gy), c);
                    }
                });
                let bytes = pixels.capacity() * size_of::<(u16, u16, f32)>();
                if cache && self.glyphs.bytes + bytes <= GlyphCache::MAX_BYTES {
                    self.glyphs.bytes += bytes;
                    self.glyphs.masks.insert(
                        key,
                        GlyphMask {
                            dx: ox - pen_x as i64,
                            dy: oy - baseline as i64,
                            pixels,
                        },
                    );
                }
            }
            pen_x += scaled.h_advance(gid);
        }
    }

    /// Draws a string using an RGBA color.
    pub fn draw_str_rgba(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], alpha: u8, font: &KoiFont, ascent: f32) {
        let scaled = font.scaled();
        let mut pen_x = x as f32;
        let baseline = y as f32 + ascent;
        for ch in text.chars() {
            let mut glyph = scaled.scaled_glyph(ch);
            let gid = glyph.id;
            glyph.position = ab_glyph::point(pen_x, baseline);
            if let Some(outlined) = scaled.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let ox = bounds.min.x as i64;
                let oy = bounds.min.y as i64;
                let (w, h) = (self.img.width() as i64, self.img.height() as i64);
                outlined.draw(|gx: u32, gy: u32, c: f32| {
                    if c <= 0.0 {
                        return;
                    }
                    let (x, y) = (ox + gx as i64, oy + gy as i64);
                    if x < 0 || y < 0 || x >= w || y >= h {
                        return;
                    }
                    // 源色 = (fill, alpha)，目标通常是全透明；按 SrcOver 合成。
                    let sa = (c * alpha as f32).clamp(0.0, 255.0);
                    if sa <= 0.0 {
                        return;
                    }
                    let d = self.img.get_pixel_mut(x as u32, y as u32);
                    let da = d.0[3] as f32;
                    let out_a = sa + da * (1.0 - sa / 255.0);
                    if out_a <= 0.0 {
                        return;
                    }
                    for (ch, &src) in fill.iter().enumerate() {
                        let blended = (src as f32 * sa + d.0[ch] as f32 * da * (1.0 - sa / 255.0)) / out_a;
                        d.0[ch] = blended.round().clamp(0.0, 255.0) as u8;
                    }
                    d.0[3] = out_a.round().clamp(0.0, 255.0) as u8;
                });
            }
            pen_x += scaled.h_advance(gid);
        }
    }

    fn draw_char(&mut self, x: i64, y: i64, ch: char, fill: [u8; 3], font: &KoiFont, ascent: f32) {
        self.draw_str(x, y, ch.encode_utf8(&mut [0; 4]), fill, font, ascent);
    }

    /// Converts the canvas to RGB pixels.
    pub fn to_rgb(self) -> image::RgbImage {
        let rgba = self.img;
        let (w, h) = rgba.dimensions();
        let mut out = image::RgbImage::new(w, h);
        let src: &[u8] = &rgba;
        let dst: &mut [u8] = &mut out;
        let (s_chunks, _) = src.as_chunks::<4>();
        let (d_chunks, _) = dst.as_chunks_mut::<3>();
        for (sp, dp) in s_chunks.iter().zip(d_chunks.iter_mut()) {
            dp[0] = sp[0];
            dp[1] = sp[1];
            dp[2] = sp[2];
        }
        out
    }

    /// Inverts the RGB channels.
    pub fn invert_rgb(&mut self) {
        let raw: &mut [u8] = &mut self.img;
        for p in raw.as_chunks_mut::<4>().0 {
            p[0] = 255 - p[0];
            p[1] = 255 - p[1];
            p[2] = 255 - p[2];
        }
    }

    /// Reduces the image palette to 256 colors.
    pub fn quantize_256(&mut self) {
        let palette = color_quant::NeuQuant::new(10, 256, self.img.as_raw());
        let mut last = None;
        let mut mapped = [0; 4];
        for pixel in self.img.pixels_mut() {
            if last != Some(pixel.0) {
                last = Some(pixel.0);
                mapped = pixel.0;
                palette.map_pixel(&mut mapped);
            }
            pixel.0 = mapped;
        }
    }

    /// Apply an antialiased mask without changing the original RGB channels.
    pub fn round_corners(&mut self, radius: u32) {
        let (w, h) = self.size();
        let r = radius.min(w / 2).min(h / 2);
        for y in 0..r {
            let dy = f64::from(r - y) - 0.5;
            for x in 0..r {
                let dx = f64::from(r - x) - 0.5;
                let coverage = (f64::from(r) + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
                if coverage >= 1.0 {
                    break;
                }
                for (px, py) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                    let alpha = &mut self.img.get_pixel_mut(px, py).0[3];
                    *alpha = (f64::from(*alpha) * coverage).round() as u8;
                }
            }
        }
    }

    pub fn report_png(mut self, radius: u32) -> Result<Vec<u8>> {
        self.round_corners(radius);
        self.to_png()
    }

    /// 编码为 PNG 字节流。
    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut buf = std::io::Cursor::new(Vec::new());
        self.img
            .write_to(&mut buf, image::ImageFormat::Png)
            .map_err(|e| crate::Error::draw(format!("PNG 编码失败: {e}")))?;
        Ok(buf.into_inner())
    }

    /// 保存到文件。
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = self.to_png()?;
        std::fs::write(path.as_ref(), bytes).map_err(|e| crate::Error::io(path.as_ref().to_path_buf(), e))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    const FONT: &[u8] = include_bytes!("../../../resources/alibaba-Regular.otf");

    fn font() -> KoiFont {
        KoiFont::from_bytes(FONT.to_vec(), 38).unwrap()
    }

    #[test]
    fn glyph_cache_preserves_subpixel_coverage_and_clipping() {
        let face = font();
        let mut cached = Canvas::new(326, 164, [31, 48, 92, 128]);
        let mut direct = Canvas::new(326, 164, [31, 48, 92, 128]);
        for font in [face.clone(), face.with_size(25), font().with_size(25)] {
            direct.glyphs.select_font(&font);
            direct.glyphs.bytes = GlyphCache::MAX_BYTES;
            for (x, y, ascent, color) in [
                (10, 0, 33.5, [255, 25, 100]),
                (60, 55, 33.5, [63, 90, 255]),
                (-30, 114, 33.25, [20, 60, 50]),
                (180, 139, 33.25, [254; 3]),
            ] {
                let text = "HK-0123 测试!";
                direct.draw_str(x, y, text, color, &font, ascent);
                cached.draw_str(x, y, text, color, &font, ascent);
            }
            assert!(direct.glyphs.masks.is_empty());
            assert!(!cached.glyphs.masks.is_empty());
            assert_eq!(cached.img, direct.img);
        }
    }

    #[test]
    fn quantization_matches_full_palette_lookup() {
        let mut canvas = Canvas::new(64, 64, [255; 4]);
        canvas.draw_block(0, 0, 50, 60, [20, 30, 10], [200, 10, 20], 255, true);
        canvas.fill_rect(13, 5, 25, 25, [0; 3], 0);
        let mut expected = canvas.img.clone();
        let palette = color_quant::NeuQuant::new(10, 256, expected.as_raw());
        for pixel in expected.pixels_mut() {
            pixel.0 = palette.lookup(palette.index_of(&pixel.0)).unwrap();
        }
        canvas.quantize_256();
        assert_eq!(canvas.img, expected);
    }

    #[test]
    fn clipped_gradient_matches_overlay() {
        for alpha in [0, 128, 255] {
            let mut expected = Canvas::new(20, 16, [110; 4]);
            let mut actual = Canvas::new(20, 16, [110; 4]);
            let block = Canvas::gradient_block(17, 25, [240, 30, 20], [100, 80, 150], alpha);
            expected.alpha_composite(&block, -1, -4);
            actual.draw_block(-1, -4, 17, 25, [240, 30, 20], [100, 80, 150], alpha, true);
            assert_eq!(actual.img, expected.img);
        }
    }

    #[test]
    fn fill_and_get() {
        let mut c = Canvas::new(10, 10, [255, 255, 255, 255]);
        c.fill_rect(2, 2, 4, 4, [255, 0, 0], 255);
        assert_eq!(c.get_pixel(3, 3), [255, 0, 0, 255]);
        assert_eq!(c.get_pixel(1, 1), [255, 255, 255, 255]);
    }

    #[test]
    fn health_status_markers_draw_without_emoji_assets() {
        let statuses = ["🟩", "🟨", "🟧", "🧊", "❌", "🔴", "⚠️", "⏳"];
        let mut canvas = Canvas::new(320, 64, [255, 255, 255, 255]);
        for (index, status) in statuses.iter().enumerate() {
            assert!(Canvas::is_health_status(status));
            assert!(canvas.draw_health_status(index as i64 * 40, 0, status, 32));
        }
        assert!(!canvas.draw_health_status(0, 0, "✅", 32));
        assert!(canvas.img.pixels().any(|pixel| pixel.0[..3] != [255, 255, 255]));
        for color in [
            [83, 173, 85],
            [245, 190, 45],
            [244, 145, 52],
            [71, 171, 212],
            [232, 55, 69],
            [225, 48, 65],
            [244, 174, 35],
            [224, 139, 43],
        ] {
            assert!(
                canvas.img.pixels().any(|pixel| pixel.0[..3] == color),
                "missing native status color {color:?}"
            );
        }
    }

    #[test]
    fn line_width_alignment_matches_pil() {
        let mut c = Canvas::new(10, 20, [0, 0, 0, 255]);
        c.line(0, 10, 9, 10, 3, [255, 255, 255]);
        assert_eq!(c.get_pixel(5, 9)[0], 255);
        assert_eq!(c.get_pixel(5, 10)[0], 255);
        assert_eq!(c.get_pixel(5, 11)[0], 255);
        assert_eq!(c.get_pixel(5, 12)[0], 0);

        let mut c2 = Canvas::new(20, 10, [0, 0, 0, 255]);
        c2.line(10, 0, 10, 9, 2, [255, 255, 255]);
        assert_eq!(c2.get_pixel(10, 5)[0], 255);
        assert_eq!(c2.get_pixel(11, 5)[0], 255);
        assert_eq!(c2.get_pixel(9, 5)[0], 0);
    }

    #[test]
    fn gradient_block_vertical() {
        let b = Canvas::gradient_block(10, 100, [0, 0, 0], [100, 0, 0], 255);
        assert_eq!(b.get_pixel(5, 0).0[0], 0);
        assert_eq!(b.get_pixel(5, 99).0[0], 99); // 100 * 99/100
    }

    /// Checks that disabling gradients produces an opaque solid block.
    #[test]
    fn c_block_grad_disabled_is_solid_and_opaque() {
        let b = Canvas::c_block_grad(10, 50, [10, 20, 30], [200, 100, 50], 64, false);
        for y in 0..50 {
            assert_eq!(b.get_pixel(3, y).0, [10, 20, 30, 255], "y={y}");
        }
    }

    #[test]
    fn c_block_grad_enabled_keeps_gradient_and_alpha() {
        let b = Canvas::c_block_grad(10, 50, [10, 20, 30], [200, 100, 50], 64, true);
        assert_eq!(b.get_pixel(3, 0).0, [10, 20, 30, 64]);
        assert!(b.get_pixel(3, 49).0[0] > 10, "启用渐变时应逐行过渡");
        assert_eq!(b.get_pixel(3, 49).0[3], 64, "渐变分支保留 c.alpha");
    }

    /// 回归：`draw_str_rgba` 必须把 alpha 写进透明底（`draw_str` 只写 RGB，等于不可见）。
    #[test]
    fn draw_str_rgba_writes_alpha() {
        let mut c = Canvas::new(200, 60, [255, 255, 255, 0]);
        let f = font();
        c.draw_str_rgba(0, 0, "koipy", [0, 0, 0], 32, &f, f.scaled().ascent());
        let max_alpha = (0..c.width())
            .flat_map(|x| (0..c.height()).map(move |y| (x, y)))
            .map(|(x, y)| c.get_pixel(x, y)[3])
            .max()
            .unwrap_or(0);
        assert_eq!(max_alpha, 32, "alpha 应等于传入值（PIL: fill alpha × 覆盖率）");
    }

    /// Checks glyph placement with a two-pixel tolerance for font rasterization.
    #[test]
    fn text_ink_position_matches_pil() {
        let mut c = Canvas::new(400, 200, [0, 0, 0, 0]);
        let f = font();
        c.draw_str(10, 10, "测试ABC", [255, 255, 255], &f, f.scaled().ascent());
        let mut bbox: Option<(i64, i64, i64, i64)> = None;
        for y in 0..c.height() as i64 {
            for x in 0..c.width() as i64 {
                if c.get_pixel(x as u32, y as u32)[0] > 0 {
                    bbox = Some(match bbox {
                        None => (x, y, x, y),
                        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                    });
                }
            }
        }
        let (x0, y0, x1, y1) = bbox.expect("应有墨迹");
        assert!((y0 - 20).abs() <= 2, "墨迹上边界应≈20（PIL），实际 {y0}");
        assert!((y1 - 55).abs() <= 2, "墨迹下边界应≈55（PIL），实际 {y1}");
        assert!((x1 - 155).abs() <= 3, "墨迹右边界应≈155（PIL），实际 {x1}");
        assert!(x0 >= 10, "墨迹左边界不应越过锚点，实际 {x0}");
    }

    #[test]
    fn text_drawing_puts_ink() {
        let mut c = Canvas::new(400, 80, [255, 255, 255, 255]);
        let f = font();
        c.draw_str(10, 10, "中", [0, 0, 0], &f, f.scaled().ascent());
        let dark = (0..c.width())
            .flat_map(|x| (0..c.height()).map(move |y| (x, y)))
            .filter(|(x, y)| c.get_pixel(*x, *y)[0] < 128)
            .count();
        assert!(dark > 50, "期望有笔画墨水像素，实际 {dark}");
    }

    #[test]
    fn paste_masked_keeps_dst_alpha() {
        let mut c = Canvas::new(4, 4, [255, 255, 255, 200]);
        let mut emoji = RgbaImage::new(2, 2);
        emoji.put_pixel(0, 0, Rgba([0, 0, 0, 255]));
        c.paste_masked(&emoji, 0, 0);
        assert_eq!(c.get_pixel(0, 0)[3], 200, "目标 alpha 不应被改写");
        assert_eq!(c.get_pixel(0, 0)[0], 0);
        assert_eq!(c.get_pixel(1, 0)[0], 255);
    }
}

#[test]
fn rounded_report_preserves_alpha_and_clamps_radius() {
    let mut image = Canvas::new(48, 60, [1, 2, 3, 180]);
    image.round_corners(0);
    assert_eq!(image.get_pixel(0, 0)[3], 180);
    image.round_corners(u32::MAX);
    for (x, y) in [(0, 0), (47, 0), (0, 59), (47, 59)] {
        assert_eq!(image.get_pixel(x, y)[3], 0);
    }
    assert_eq!(image.get_pixel(24, 30)[3], 180);
    assert!((0..24).any(|x| (1..180).contains(&image.get_pixel(x, 0)[3])));
}

#[test]
fn report_png_encodes_the_configured_corner_alpha() -> crate::Result<()> {
    for (radius, alpha) in [(0, 255), (24, 0)] {
        let bytes = Canvas::new(100, 60, [10, 20, 30, 255]).report_png(radius)?;
        let image = image::load_from_memory(&bytes).expect("valid report PNG").into_rgba8();
        assert_eq!(image.get_pixel(0, 0)[3], alpha);
        assert_eq!(image.get_pixel(24, 0)[3], 255);
    }
    Ok(())
}
