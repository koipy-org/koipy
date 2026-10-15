//! logo 绘制用的小型栅格原语：对应各 `utils/logo/*.py` 里用到的
//! `ImageDraw.polygon` / `rounded_rectangle` / `ImageFilter.MaxFilter` /
//! `ImageOps.mirror` 等子集。与 PIL 不做像素级一致（感知阈值即可）。

use image::{Rgba, RgbaImage};

/// 多边形扫描线填充（even-odd），坐标为 f32 画布坐标。
/// 对应 `ImageDraw.polygon(xy, fill=...)`。
pub fn polygon(img: &mut RgbaImage, pts: &[(f32, f32)], color: [u8; 4]) {
    if pts.len() < 2 {
        return;
    }
    let (w, h) = img.dimensions();
    let min_y = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor().max(0.0);
    let max_y = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil().min(h as f32);
    for py in (min_y as u32)..(max_y as u32) {
        let cy = py as f32 + 0.5;
        let mut xs: Vec<f32> = Vec::new();
        for i in 0..pts.len() {
            let (x1, y1) = pts[i];
            let (x2, y2) = pts[(i + 1) % pts.len()];
            if y1 == y2 {
                continue;
            }
            if (cy >= y1.min(y2)) && (cy < y1.max(y2)) {
                xs.push(x1 + (cy - y1) / (y2 - y1) * (x2 - x1));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 0;
        while i + 1 < xs.len() {
            let x0 = xs[i].ceil().max(0.0) as u32;
            let x1 = (xs[i + 1].floor() as i64).min(w as i64 - 1);
            for x in x0..=(x1.max(0) as u32) {
                if (x as i64) < w as i64 {
                    img.put_pixel(x, py, Rgba(color));
                }
            }
            i += 2;
        }
    }
}

/// 实心椭圆，对应 `ImageDraw.ellipse(bbox, fill=...)`（bbox 为外接矩形）。
/// 用于 miu 的 `_stroke`：在每个顶点画一个半径为 `width/2` 的圆。
pub fn ellipse(img: &mut RgbaImage, x1: f64, y1: f64, x2: f64, y2: f64, color: [u8; 4]) {
    let cx = (x1 + x2) / 2.0;
    let cy = (y1 + y2) / 2.0;
    let rx = ((x2 - x1) / 2.0).abs();
    let ry = ((y2 - y1) / 2.0).abs();
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let (w, h) = img.dimensions();
    let min_x = (cx - rx).floor().max(0.0) as u32;
    let max_x = (cx + rx).ceil().min(w as f64) as u32;
    let min_y = (cy - ry).floor().max(0.0) as u32;
    let max_y = (cy + ry).ceil().min(h as f64) as u32;
    for py in min_y..max_y {
        let dy = (py as f64 + 0.5 - cy) / ry;
        for px in min_x..max_x {
            let dx = (px as f64 + 0.5 - cx) / rx;
            if dx * dx + dy * dy <= 1.0 {
                img.put_pixel(px, py, Rgba(color));
            }
        }
    }
}

/// 粗折线，对应 `ImageDraw.line(points, fill=..., width=...)`：按「到线段的距离
/// ≤ width/2」填充。PIL 的 `joint="curve"` 圆角由调用方在顶点补圆（见 miu `_stroke`）近似。
pub fn line(img: &mut RgbaImage, points: &[(f64, f64)], width: f64, color: [u8; 4]) {
    if points.len() < 2 {
        return;
    }
    let half = (width / 2.0).max(0.0);
    let (w, h) = img.dimensions();
    for seg in points.windows(2) {
        let (x1, y1) = seg[0];
        let (x2, y2) = seg[1];
        let min_x = (x1.min(x2) - half).floor().max(0.0) as u32;
        let max_x = (x1.max(x2) + half).ceil().min(w as f64) as u32;
        let min_y = (y1.min(y2) - half).floor().max(0.0) as u32;
        let max_y = (y1.max(y2) + half).ceil().min(h as f64) as u32;
        let (dx, dy) = (x2 - x1, y2 - y1);
        let len2 = dx * dx + dy * dy;
        for py in min_y..max_y {
            for px in min_x..max_x {
                let (fx, fy) = (px as f64 + 0.5, py as f64 + 0.5);
                let t = if len2 > 0.0 {
                    (((fx - x1) * dx + (fy - y1) * dy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (fx - (x1 + t * dx), fy - (y1 + t * dy));
                if ex * ex + ey * ey <= half * half {
                    img.put_pixel(px, py, Rgba(color));
                }
            }
        }
    }
}

/// 圆角矩形，对应 `ImageDraw.rounded_rectangle(bbox, radius=r, fill=..., outline=..., width=...)`。
#[allow(clippy::too_many_arguments)]
pub fn rounded_rectangle(
    img: &mut RgbaImage,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    radius: i64,
    fill: Option<[u8; 4]>,
    outline: Option<[u8; 4]>,
    width: i64,
) {
    let radius = radius.max(0);
    // 矩形主体（避开四角圆弧区）
    if let Some(c) = fill {
        fill_rect(img, x1 + radius, y1, x2 - radius, y2, c);
        fill_rect(img, x1, y1 + radius, x2, y2 - radius, c);
        // 四个角象限
        quadrant(img, x1, y1, x1 + radius, y1 + radius, radius, true, true, c);
        quadrant(img, x2 - radius, y1, x2, y1 + radius, radius, false, true, c);
        quadrant(img, x1, y2 - radius, x1 + radius, y2, radius, true, false, c);
        quadrant(img, x2 - radius, y2 - radius, x2, y2, radius, false, false, c);
    }
    if let Some(c) = outline {
        let w = width.max(1);
        draw_rounded_border(img, x1, y1, x2, y2, radius, w, c);
    }
}

#[allow(clippy::too_many_arguments)]
fn quadrant(
    img: &mut RgbaImage,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    radius: i64,
    left: bool,
    top: bool,
    color: [u8; 4],
) {
    // 圆角弧心在内侧角（对应 PIL rounded_rectangle：角弧与两条边相切）。
    // 象限框为 radius×radius，故弧心即内侧角。
    let cx = if left { x1 + radius } else { x2 - radius };
    let cy = if top { y1 + radius } else { y2 - radius };
    for y in y1..y2 {
        for x in x1..x2 {
            let dx = (x - cx) as f32;
            let dy = (y - cy) as f32;
            if (dx * dx + dy * dy).sqrt() <= radius as f32 {
                put(img, x, y, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rounded_border(
    img: &mut RgbaImage,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    radius: i64,
    width: i64,
    color: [u8; 4],
) {
    // 外圈沿圆角矩形路径画 width 宽的带（简化：分层收缩矩形/圆角描边）
    for i in 0..width {
        let (a, b, c, d) = (x1 + i, y1 + i, x2 - i, y2 - i);
        let r = (radius - i).max(0);
        hline(img, a + r, b, c - r, color);
        hline(img, a + r, d, c - r, color);
        vline(img, a, b + r, d - r, color);
        vline(img, c, b + r, d - r, color);
        arc_border(img, a, b, a + 2 * r, b + 2 * r, r, i, color, true, true);
        arc_border(img, c - 2 * r, b, c, b + 2 * r, r, i, color, false, true);
        arc_border(img, a, d - 2 * r, a + 2 * r, d, r, i, color, true, false);
        arc_border(img, c - 2 * r, d - 2 * r, c, d, r, i, color, false, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn arc_border(
    img: &mut RgbaImage,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    radius: i64,
    inset: i64,
    color: [u8; 4],
    left: bool,
    top: bool,
) {
    if radius <= 0 {
        return;
    }
    let cx = if left { x2 - radius } else { x1 + radius };
    let cy = if top { y2 - radius } else { y1 + radius };
    for y in y1..y2 {
        for x in x1..x2 {
            let dx = (x - cx) as f32;
            let dy = (y - cy) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            let outer = (radius - inset) as f32;
            let inner = (radius - inset - 1).max(0) as f32;
            if dist <= outer && dist > inner {
                put(img, x, y, color);
            }
        }
    }
}

fn hline(img: &mut RgbaImage, x1: i64, y: i64, x2: i64, color: [u8; 4]) {
    for x in x1..=x2 {
        put(img, x, y, color);
    }
}

fn vline(img: &mut RgbaImage, x: i64, y1: i64, y2: i64, color: [u8; 4]) {
    for y in y1..=y2 {
        put(img, x, y, color);
    }
}

/// 实心矩形（含端点）。
pub fn fill_rect(img: &mut RgbaImage, x1: i64, y1: i64, x2: i64, y2: i64, color: [u8; 4]) {
    for y in y1..y2 {
        for x in x1..x2 {
            put(img, x, y, color);
        }
    }
}

fn put(img: &mut RgbaImage, x: i64, y: i64, color: [u8; 4]) {
    let (w, h) = (img.width() as i64, img.height() as i64);
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    img.put_pixel(x as u32, y as u32, Rgba(color));
}

/// alpha 通道的最大值滤波，对应 `alpha.filter(ImageFilter.MaxFilter(size))`。
/// `size` 为奇数方块核。
pub fn max_filter_alpha(img: &RgbaImage, size: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let k = (size / 2) as i64;
    let mut out = RgbaImage::new(w, h);
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let mut m = 0u8;
            for dy in -k..=k {
                for dx in -k..=k {
                    let (sx, sy) = (x + dx, y + dy);
                    if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                        continue;
                    }
                    m = m.max(img.get_pixel(sx as u32, sy as u32).0[3]);
                }
            }
            let p = img.get_pixel(x as u32, y as u32).0;
            out.put_pixel(x as u32, y as u32, Rgba([p[0], p[1], p[2], m]));
        }
    }
    out
}

/// 垂直线性渐变，对应 logo/surge.py 的 `create_gradient`。
pub fn vertical_gradient(width: u32, height: u32, top: [u8; 4], bottom: [u8; 4]) -> RgbaImage {
    let mut img = RgbaImage::new(width.max(1), height.max(1));
    for y in 0..img.height() {
        // Python: Image.composite(bottom, top, mask)，mask=255 处取 bottom
        let t = y as f64 / height.max(1) as f64;
        let blend = |a: u8, b: u8| -> u8 { (a as f64 * (1.0 - t) + b as f64 * t).round() as u8 };
        for x in 0..img.width() {
            img.put_pixel(
                x,
                y,
                Rgba([
                    blend(top[0], bottom[0]),
                    blend(top[1], bottom[1]),
                    blend(top[2], bottom[2]),
                    blend(top[3], bottom[3]),
                ]),
            );
        }
    }
    img
}

/// `ImageOps.mirror`：水平镜像。
pub fn mirror(img: &RgbaImage) -> RgbaImage {
    image::imageops::flip_horizontal(img)
}

/// LANCZOS 降采样近似（image crate 用 CatmullRom，已批准差异候选）。
pub fn resize_lanczos(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    image::imageops::resize(img, w.max(1), h.max(1), image::imageops::FilterType::CatmullRom)
}

/// 读取 PNG（对应 `Image.open(...).convert("RGBA")`）。
pub fn load_png(path: &std::path::Path) -> crate::Result<RgbaImage> {
    let img = image::ImageReader::open(path)
        .and_then(|r| {
            r.decode()
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        })
        .map_err(|e| crate::Error::io(path.to_path_buf(), e))?;
    Ok(img.to_rgba8())
}

/// 保存 PNG（对应 `img.save(cache_file)`，目录不存在则创建）。
pub fn save_png(img: &RgbaImage, path: &std::path::Path) -> crate::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::Error::io(dir.to_path_buf(), e))?;
    }
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(
            &mut std::io::BufWriter::new(
                std::fs::File::create(path).map_err(|e| crate::Error::io(path.to_path_buf(), e))?,
            ),
            image::ImageFormat::Png,
        )
        .map_err(|e| {
            crate::Error::io(
                path.to_path_buf(),
                std::io::Error::new(std::io::ErrorKind::InvalidData, e),
            )
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn polygon_fills_interior() {
        let mut img = RgbaImage::new(10, 10);
        polygon(
            &mut img,
            &[(2.0, 2.0), (8.0, 2.0), (8.0, 8.0), (2.0, 8.0)],
            [255, 0, 0, 255],
        );
        assert_eq!(img.get_pixel(5, 5).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 5).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(5, 1).0, [0, 0, 0, 0]);
    }

    #[test]
    fn mirror_flips() {
        let mut img = RgbaImage::new(2, 1);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        let m = mirror(&img);
        assert_eq!(m.get_pixel(1, 0).0, [255, 0, 0, 255]);
        assert_eq!(m.get_pixel(0, 0).0, [0, 0, 0, 0]);
    }

    #[test]
    fn max_filter_dilates_alpha() {
        let mut img = RgbaImage::new(5, 5);
        img.put_pixel(2, 2, Rgba([0, 0, 0, 255]));
        let d = max_filter_alpha(&img, 3);
        assert_eq!(d.get_pixel(1, 1).0[3], 255);
        assert_eq!(d.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn gradient_interpolates() {
        let g = vertical_gradient(2, 10, [0, 0, 0, 255], [100, 0, 0, 255]);
        let mid = g.get_pixel(0, 5).0[0];
        assert!((45..=55).contains(&mid));
    }

    #[test]
    fn ellipse_fills_disc() {
        let mut img = RgbaImage::new(20, 20);
        ellipse(&mut img, 5.0, 5.0, 15.0, 15.0, [255, 0, 0, 255]);
        // 圆心与近心点着色，四角与框外保持透明
        assert_eq!(img.get_pixel(10, 10).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(6, 10).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(5, 5).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0, 0]);
    }

    #[test]
    fn line_strokes_segment() {
        let mut img = RgbaImage::new(20, 20);
        line(&mut img, &[(2.0, 10.0), (18.0, 10.0)], 4.0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(10, 10).0, [0, 255, 0, 255]);
        // 宽度 4 → 覆盖 y=8..=11（半宽 2）
        assert_eq!(img.get_pixel(10, 8).0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(10, 12).0, [0, 0, 0, 0]);
    }

    #[test]
    fn rounded_rectangle_rounds_corners() {
        let mut img = RgbaImage::new(20, 20);
        rounded_rectangle(&mut img, 0, 0, 19, 19, 6, Some([0, 0, 255, 255]), None, 0);
        // 四角应被圆角裁掉（对应 PIL rounded_rectangle）
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert_eq!(img.get_pixel(19, 19).0[3], 0);
        // 边中点与内部实心
        assert_eq!(img.get_pixel(10, 0).0, [0, 0, 255, 255]);
        assert_eq!(img.get_pixel(10, 10).0, [0, 0, 255, 255]);
    }
}
