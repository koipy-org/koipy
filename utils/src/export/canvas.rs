//! 栅格画布：对应 PIL `Image` + `ImageDraw` + `pilmoji/RainbowDraw.text` 的绘图原语。
//!
//! 语义对齐点：
//! - `color_block`：Python `Image.new('RGBA', size, rgba[:3])` —— **alpha 被丢弃**，实际不透明。
//! - `c_block_grad`：逐行线性渐变，带 `c.alpha`。
//! - `ImageDraw.line(width=w)`：以线段为中心的横向覆盖带（实测 w=3 → c-1..c+1，w=2 → c..c+1）。
//! - `paste(..., mask)`：按 alpha 混合 RGB，目标像素 alpha 不变。
//! - `Image.alpha_composite`：标准 SrcOver（含 alpha 通道）。
//! - 文本：默认锚点 `la`（y 为 ascender 顶），这里用 baseline = y + ascent。
//! - emoji：`RainbowDraw.text` 逐 node 推进，emoji 宽度 = `int(scale * font.size)`。

use std::path::Path;

use ab_glyph::ScaleFont;
use image::{Rgba, RgbaImage};

use crate::Result;
use crate::export::emoji::{EmojiSource, to_nodes};
use crate::export::font::{KoiFont, TextMeter};

/// 文本绘制的 emoji 相关选项（`RainbowDraw.text` 的参数面）。
#[derive(Debug, Clone)]
pub struct TextOpts<'a> {
    /// emoji 源；为 None 时不做 emoji 替换（对应普通 `ImageDraw.text`）。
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
}

fn blend_channel(dst: u8, src: u8, cov: f32) -> u8 {
    (src as f32 * cov + dst as f32 * (1.0 - cov)).round().clamp(0.0, 255.0) as u8
}

/// 对应 `RainbowDraw._get_frame_color`：HSV → RGB 的彩虹帧色。
/// 全程 f64，与 Python `colorsys.hsv_to_rgb` 逐位一致（差分锚定）。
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
        Self {
            img: RgbaImage::from_pixel(width.max(1), height.max(1), Rgba(rgba)),
        }
    }

    pub fn from_image(img: RgbaImage) -> Self {
        Self { img }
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

    /// 对应 `Image.paste(img, pos)`（不带掩码，直接覆盖，含 alpha）。
    pub fn paste(&mut self, src: &RgbaImage, x: i64, y: i64) {
        let dw = self.img.width() as i64;
        let dh = self.img.height() as i64;
        for sy in 0..src.height() as i64 {
            let dy = y + sy;
            if dy < 0 || dy >= dh {
                continue;
            }
            for sx in 0..src.width() as i64 {
                let dx = x + sx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let p = *src.get_pixel(sx as u32, sy as u32);
                self.img.put_pixel(dx as u32, dy as u32, p);
            }
        }
    }

    /// 对应 `Image.paste(img, pos, mask=img)`：RGB 按 alpha 混合，目标 alpha 不变。
    pub fn paste_masked(&mut self, src: &RgbaImage, x: i64, y: i64) {
        let dw = self.img.width() as i64;
        let dh = self.img.height() as i64;
        for sy in 0..src.height() as i64 {
            let dy = y + sy;
            if dy < 0 || dy >= dh {
                continue;
            }
            for sx in 0..src.width() as i64 {
                let dx = x + sx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let p = src.get_pixel(sx as u32, sy as u32);
                let cov = p.0[3] as f32 / 255.0;
                if cov <= 0.0 {
                    continue;
                }
                let d = self.img.get_pixel_mut(dx as u32, dy as u32);
                for c in 0..3 {
                    d.0[c] = blend_channel(d.0[c], p.0[c], cov);
                }
            }
        }
    }

    /// 对应 `Image.alpha_composite(im, dest=(x, y))`：标准 SrcOver。
    pub fn alpha_composite(&mut self, src: &RgbaImage, x: i64, y: i64) {
        image::imageops::overlay(&mut self.img, src, x, y);
    }

    /// 纯色矩形（对应 `Image.new('RGBA', size, rgb)` 的填充）。
    pub fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, rgb: [u8; 3], alpha: u8) {
        let dw = self.img.width() as i64;
        let dh = self.img.height() as i64;
        for yy in y..y + h {
            if yy < 0 || yy >= dh {
                continue;
            }
            for xx in x..x + w {
                if xx < 0 || xx >= dw {
                    continue;
                }
                self.img
                    .put_pixel(xx as u32, yy as u32, Rgba([rgb[0], rgb[1], rgb[2], alpha]));
            }
        }
    }

    /// 对应 `ImageDraw.line(p1, p2, fill, width)` 的横/竖线（宽线覆盖带对齐 PIL）。
    pub fn line(&mut self, x1: i64, y1: i64, x2: i64, y2: i64, width: i64, rgb: [u8; 3]) {
        let width = width.max(1);
        if y1 == y2 {
            // 横线：行覆盖 [y - (w-1)/2, y + w/2]
            let lo = y1 - (width - 1) / 2;
            let hi = y1 + width / 2;
            let (xa, xb) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
            for y in lo..=hi {
                for x in xa..=xb {
                    self.put(x, y, rgb, 255);
                }
            }
        } else if x1 == x2 {
            let lo = x1 - (width - 1) / 2;
            let hi = x1 + width / 2;
            let (ya, yb) = if y1 <= y2 { (y1, y2) } else { (y2, y1) };
            for x in lo..=hi {
                for y in ya..=yb {
                    self.put(x, y, rgb, 255);
                }
            }
        } else {
            // 斜线在 export.py 中不存在；给一个简单插值实现兜底。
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

    /// 对应 `DrawUtils.color_block`：纯色块。
    ///
    /// ⚠️ 原版实现是 `rgba = getrgb(c.value) + (c.alpha,); rgba = rgba[:3]`，
    /// 再 `Image.new('RGBA', size, rgba)` —— **alpha 被截掉后默认 255**，
    /// 也就是说关掉渐变时色块是**不透明**的。这里必须逐字复刻，不能拿 `c.alpha`。
    pub fn color_block(w: i64, h: i64, rgb: [u8; 3]) -> RgbaImage {
        let w = w.max(0) as u32;
        let h = h.max(0) as u32;
        RgbaImage::from_pixel(w, h, Rgba([rgb[0], rgb[1], rgb[2], 255]))
    }

    /// 对应 `DrawUtils.c_block_grad(size, c, enable_grad)`：
    /// `image.endColorsSwitch` 为 false 时退化成纯色块（`color_block`）。
    pub fn c_block_grad(w: i64, h: i64, start: [u8; 3], end: [u8; 3], alpha: u8, enable_grad: bool) -> RgbaImage {
        if !enable_grad {
            return Self::color_block(w, h, start);
        }
        Self::gradient_block(w, h, start, end, alpha)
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
            let t = y as f32 / h as f32;
            let r = (start[0] as f32 + (end[0] as f32 - start[0] as f32) * t) as i64 as u8;
            let g = (start[1] as f32 + (end[1] as f32 - start[1] as f32) * t) as i64 as u8;
            let b = (start[2] as f32 + (end[2] as f32 - start[2] as f32) * t) as i64 as u8;
            for x in 0..w {
                img.put_pixel(x, y, Rgba([r, g, b, alpha]));
            }
        }
        img
    }

    /// 对应 `RainbowDraw.text`（含 emoji 行内混排与彩虹帧色）。
    ///
    /// `x`/`y` 为 PIL `la` 锚点坐标（y 是 ascender 顶）。
    pub fn draw_text(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont, opts: &TextOpts) {
        let scaled = font.scaled();
        let ascent = scaled.ascent();
        let font_size = font.size();
        let animated = opts.frame_index >= 0;
        let node_spacing = 0i64;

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
                            pen_x += font.text_width(&ch.to_string());
                        }
                    } else {
                        self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                        pen_x += node_spacing + text_width;
                    }
                    continue;
                }

                // emoji node
                let mut stream_path = None;
                if let Some(source) = opts.emoji_source {
                    stream_path = source.get_file_path(&node.content);
                }

                let Some(path) = stream_path else {
                    // 找不到图片资源：原样绘制文本（原版行为）。
                    self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                    pen_x += node_spacing + text_width;
                    continue;
                };

                let Ok(asset) = image::ImageReader::open(&path).and_then(|r| {
                    r.decode()
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) else {
                    self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                    pen_x += node_spacing + text_width;
                    continue;
                };

                let mut asset = asset.to_rgba8();
                let width = (1.0f32 * font_size as f32) as i64; // emoji_scale_factor 恒为 1
                let size_w = width.max(1) as u32;
                let size_h = ((asset.height() as f32 / asset.width().max(1) as f32) * size_w as f32).ceil() as u32;
                asset = image::imageops::resize(&asset, size_w, size_h, image::imageops::FilterType::CatmullRom);

                let (ox, oy) = opts.emoji_offset;
                if opts.invert_emoji {
                    for px in asset.pixels_mut() {
                        px.0[0] = 255 - px.0[0];
                        px.0[1] = 255 - px.0[1];
                        px.0[2] = 255 - px.0[2];
                    }
                    self.paste(&asset, pen_x + ox, pen_y + oy);
                } else {
                    self.paste_masked(&asset, pen_x + ox, pen_y + oy);
                }
                pen_x += node_spacing + width;
            }
            pen_y += opts.spacing + font_size;
        }
    }

    /// 普通 `ImageDraw.text`：不做 emoji 处理，整串绘制。
    pub fn draw_str(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont, ascent: f32) {
        let scaled = font.scaled();
        let mut pen_x = x as f32;
        let baseline = y as f32 + ascent;
        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            let mut glyph = scaled.scaled_glyph(ch);
            glyph.position = ab_glyph::point(pen_x, baseline);
            if let Some(outlined) = scaled.outline_glyph(glyph) {
                // ab_glyph 的 draw 闭包坐标是字形局部像素坐标，需换算到画布绝对坐标。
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
                    let d = self.img.get_pixel_mut(x as u32, y as u32);
                    let cov = c;
                    for (dc, fc) in d.0.iter_mut().take(3).zip(fill.iter()) {
                        *dc = blend_channel(*dc, *fc, cov);
                    }
                    // PIL 文本走 paste(mask)：目标 alpha 不变
                });
            }
            pen_x += scaled.h_advance(gid);
        }
    }

    /// 对应 PIL `ImageDraw.text((x, y), text, fill=rgba)` **画在透明底上**的效果。
    ///
    /// 与 [`Canvas::draw_str`] 的区别：那个只改 RGB（等价 PIL 的 `paste(mask)`，
    /// 目标 alpha 不变），画在 alpha 全 0 的透明底上等于什么都没画。
    /// PIL 的 `text` 在 RGBA 图上会按 `ink_alpha × 覆盖率` 写入 alpha 通道
    /// （实测：`fill=(0,0,0,32)` → alpha 最大值 32，边缘更小），水印必须走这条路径。
    pub fn draw_str_rgba(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], alpha: u8, font: &KoiFont, ascent: f32) {
        let scaled = font.scaled();
        let mut pen_x = x as f32;
        let baseline = y as f32 + ascent;
        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            let mut glyph = scaled.scaled_glyph(ch);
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
        self.draw_str(x, y, &ch.to_string(), fill, font, ascent);
    }

    /// 对应 `Image.convert("RGB")`：丢弃 alpha（不做合成）。
    pub fn to_rgb(self) -> image::RgbImage {
        let rgba = self.img;
        let (w, h) = rgba.dimensions();
        let mut out = image::RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let p = rgba.get_pixel(x, y);
                out.put_pixel(x, y, image::Rgb([p.0[0], p.0[1], p.0[2]]));
            }
        }
        out
    }

    /// 对应 `ImageOps.invert`（RGB 域：255 - c）。
    pub fn invert_rgb(&mut self) {
        for p in self.img.pixels_mut() {
            p.0[0] = 255 - p.0[0];
            p.0[1] = 255 - p.0[1];
            p.0[2] = 255 - p.0[2];
        }
    }

    /// 对应 `img.quantize(256, kmeans=1)`：调色板压缩。
    /// PIL 用 k-means，这里用 NeuQuant，属已批准差异候选。
    pub fn quantize_256(&mut self) {
        let mut rgba = std::mem::take(&mut self.img);
        let (w, h) = rgba.dimensions();
        let nq = color_quant::NeuQuant::new(10, 256, rgba.as_mut());
        let cmap = nq.color_map_rgba();
        let mut out = RgbaImage::new(w, h);
        for (x, y, p) in rgba.enumerate_pixels() {
            let idx = nq.index_of(&p.0);
            out.put_pixel(
                x,
                y,
                Rgba([cmap[idx * 4], cmap[idx * 4 + 1], cmap[idx * 4 + 2], cmap[idx * 4 + 3]]),
            );
        }
        self.img = out;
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
    fn fill_and_get() {
        let mut c = Canvas::new(10, 10, [255, 255, 255, 255]);
        c.fill_rect(2, 2, 4, 4, [255, 0, 0], 255);
        assert_eq!(c.get_pixel(3, 3), [255, 0, 0, 255]);
        assert_eq!(c.get_pixel(1, 1), [255, 255, 255, 255]);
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

    /// `image.endColorsSwitch=false` 时必须退化成纯色块（原版 `c_block_grad` 的早退分支）。
    #[test]
    fn c_block_grad_disabled_is_solid_and_opaque() {
        let b = Canvas::c_block_grad(10, 50, [10, 20, 30], [200, 100, 50], 64, false);
        for y in 0..50 {
            // 纯色：整块都是 value 色，且**不透明**（原版 `rgba[:3]` 丢掉了 alpha）。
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

    /// 回归（FIX-009）：字号按 PIL 的 em 语义缩放后，`draw_str` 的墨迹位置应与
    /// PIL `ImageDraw.text((10, 10), "测试ABC", font=truetype(f, 38))` 一致
    /// （PIL 实测墨迹 bbox `(11, 20, 155, 55)`；容差 2px 给 FreeType 取整差异）。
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
