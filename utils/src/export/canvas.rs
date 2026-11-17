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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::ScaleFont;
use image::{Rgba, RgbaImage};

use crate::Result;
use crate::export::emoji::{EmojiSource, to_nodes};
use crate::export::font::{KoiFont, TextMeter};

/// 进程级图片资源缓存：路径 → 解码后的原图 + 按尺寸记忆化的缩放副本。
///
/// `RainbowDraw.text` 的 emoji 与 `_draw_stack` 的栈图标原先每遇到一个节点
/// 都重新 open/decode/resize 同一张 PNG；结果只由 (路径, 目标尺寸) 决定。
/// 只缓存**成功解码**的结果：资源包（Twemoji）首次运行尚未下载完成时，
/// 后续仍会重新尝试，不会被空结果卡住。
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
        original: decoded.to_rgba8(),
        variants: Mutex::new(HashMap::new()),
    });
    let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(path.to_path_buf(), Arc::clone(&asset));
    Some(asset)
}

/// 取（并缓存）按 CatmullRom 缩放后的副本，语义与原先每次 resize 一致。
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
    ///
    /// 按行 `copy_from_slice` 批量写，避免逐像素 `get_pixel`/`put_pixel` 的
    /// 双重边界检查；像素结果与逐像素版本完全相同。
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

    /// 对应 `Image.paste(img, pos, mask=img)`：RGB 按 alpha 混合，目标 alpha 不变。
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

    /// 对应 `Image.alpha_composite(im, dest=(x, y))`：标准 SrcOver。
    pub fn alpha_composite(&mut self, src: &RgbaImage, x: i64, y: i64) {
        image::imageops::overlay(&mut self.img, src, x, y);
    }

    /// 纯色矩形（对应 `Image.new('RGBA', size, rgb)` 的填充）。
    pub fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, rgb: [u8; 3], alpha: u8) {
        let (dw, dh) = (self.img.width() as i64, self.img.height() as i64);
        let Some((x0, x1, y0, y1)) = clip_rect(dw, dh, w, h, x, y) else {
            return;
        };
        let px = [rgb[0], rgb[1], rgb[2], alpha];
        for dy in y0..y1 {
            let d = row_mut(&mut self.img, dy as u32, x0 as usize, x1 as usize);
            // 先放一个像素，再按倍增复制铺满整行：O(log n) 次大块 memcpy，
            // 既不逐像素写，也无需为每行分配模板缓冲。
            d[..4].copy_from_slice(&px);
            let mut filled = 4;
            while filled < d.len() {
                let n = filled.min(d.len() - filled);
                d.copy_within(0..n, filled);
                filled += n;
            }
        }
    }

    /// 对应 `ImageDraw.line(p1, p2, fill, width)` 的横/竖线（宽线覆盖带对齐 PIL）。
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

    /// 色块绘制（对应 `c_block_grad` + `alpha_composite` 的组合）。
    ///
    /// `enable_grad=false` 时 `c_block_grad` 退化成 alpha=255 的纯色块，而
    /// `imageops::overlay` 对不透明源等价于直接覆盖（其 `blend` 公式在 fg_a=1
    /// 时输出恒等于源像素）。因此纯色路径直接批量填充，跳过整张 RgbaImage
    /// 的分配与逐像素混合；渐变路径保持原样。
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
        if enable_grad {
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
            let t = y as f32 / h as f32;
            let r = (start[0] as f32 + (end[0] as f32 - start[0] as f32) * t) as i64 as u8;
            let g = (start[1] as f32 + (end[1] as f32 - start[1] as f32) * t) as i64 as u8;
            let b = (start[2] as f32 + (end[2] as f32 - start[2] as f32) * t) as i64 as u8;
            // 渐变只随 y 变化：算一次颜色，整行批量写。
            let px = [r, g, b, alpha];
            let row = row_mut(&mut img, y, 0, w as usize);
            for p in row.as_chunks_mut::<4>().0 {
                p.copy_from_slice(&px);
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

                let Some(asset) = image_asset(&path) else {
                    self.draw_str(pen_x, pen_y, &node.content, fill, font, ascent);
                    pen_x += node_spacing + text_width;
                    continue;
                };

                let width = (1.0f32 * font_size as f32) as i64; // emoji_scale_factor 恒为 1
                let size_w = width.max(1) as u32;
                let size_h = ((asset.original.height() as f32 / asset.original.width().max(1) as f32) * size_w as f32)
                    .ceil() as u32;
                let bitmap = resized_asset(&asset, size_w, size_h);

                let (ox, oy) = opts.emoji_offset;
                if opts.invert_emoji {
                    // 反色只作用于本次粘贴的副本，不能污染共享缓存。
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

    /// 对应 `ImageOps.invert`（RGB 域：255 - c）。
    pub fn invert_rgb(&mut self) {
        let raw: &mut [u8] = &mut self.img;
        for p in raw.as_chunks_mut::<4>().0 {
            p[0] = 255 - p[0];
            p[1] = 255 - p[1];
            p[2] = 255 - p[2];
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
