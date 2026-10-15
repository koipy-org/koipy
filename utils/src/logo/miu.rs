//! 对应 `utils/logo/miu.py`：橙色圆角背景 + 白色 "miu" 字形（描边圆 + 粗折线）。
//!
//! 注意：原版 `Logo.miu.draw()` **不接受 background 参数**（与其它 logo 不同），
//! 这里同样只接收 `resources_dir`，不做对比度处理。

use std::path::Path;

use image::{Rgba, RgbaImage};

use crate::Result;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";
const VIEWBOX: i64 = 512;
const SUPERSAMPLE: f64 = 8.0;
const CORNER_RADIUS: f64 = 112.0;
const BACKGROUND_COLOR: &str = "#F2793D";
const GLYPH_COLOR: &str = "#FFFFFF";
const STROKE_WIDTH: f64 = 40.0;
const TRIANGLE_STROKE_WIDTH: f64 = 12.0;
const OFFSET_X: f64 = -13.0;
const OFFSET_Y: f64 = -14.0;

/// 对应 `_stroke`：先在每个顶点画实心圆，再画粗折线（`joint="curve"`）。
fn stroke(img: &mut RgbaImage, points: &[(f64, f64)], width: f64, color: [u8; 4]) {
    let radius = width / 2.0;
    for &(x, y) in points {
        raster::ellipse(img, x - radius, y - radius, x + radius, y + radius, color);
    }
    raster::line(img, points, width, color);
}

/// 对应 `_arc_points`：`steps + 1` 个点，角度用弧度制，y 轴向下。
fn arc_points(cx: f64, cy: f64, radius: f64, start_deg: f64, end_deg: f64, steps: i64) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(steps as usize + 1);
    for index in 0..=steps {
        let deg = start_deg + (end_deg - start_deg) * index as f64 / steps as f64;
        let rad = deg.to_radians();
        points.push((cx + radius * rad.cos(), cy + radius * rad.sin()));
    }
    points
}

/// 对应 `_quad_points`：二次贝塞尔采样（`steps + 1` 个点）。
fn quad_points(p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), steps: i64) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(steps as usize + 1);
    for index in 0..=steps {
        let t = index as f64 / steps as f64;
        let x = (1.0 - t).powi(2) * p0.0 + 2.0 * (1.0 - t) * t * p1.0 + t.powi(2) * p2.0;
        let y = (1.0 - t).powi(2) * p0.1 + 2.0 * (1.0 - t) * t * p1.1 + t.powi(2) * p2.1;
        points.push((x, y));
    }
    points
}

pub fn draw(resources_dir: &Path) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(&resources_dir.join(LOGO_CACHE_DIR), "miu", &[]);
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let scale = SUPERSAMPLE;
    let size = (VIEWBOX as f64 * scale) as u32;
    let mut img = RgbaImage::from_pixel(size, size, Rgba([255, 255, 255, 0]));

    let bg = crate::export::color::getrgb(BACKGROUND_COLOR)?;
    let fg = crate::export::color::getrgb(GLYPH_COLOR)?;
    let bg_rgba = [bg[0], bg[1], bg[2], 255];
    let fg_rgba = [fg[0], fg[1], fg[2], 255];

    raster::rounded_rectangle(
        &mut img,
        0,
        0,
        size as i64 - 1,
        size as i64 - 1,
        (CORNER_RADIUS * scale) as i64,
        Some(bg_rgba),
        None,
        0,
    );

    let pt = |x: f64, y: f64| -> (f64, f64) { ((x + OFFSET_X) * scale, (y + OFFSET_Y) * scale) };

    let stroke_width = STROKE_WIDTH * scale;

    // 左竖线
    stroke(&mut img, &[pt(196.0, 204.0), pt(196.0, 400.0)], stroke_width, fg_rgba);

    // 拱形：左竖线 → 180°..0° 圆弧 → 右上竖线
    let mut arch = vec![pt(196.0, 204.0), pt(196.0, 296.0)];
    arch.extend(
        arc_points(256.0, 296.0, 60.0, 180.0, 0.0, 120)
            .into_iter()
            .map(|(x, y)| pt(x, y)),
    );
    arch.push(pt(316.0, 204.0));
    stroke(&mut img, &arch, stroke_width, fg_rgba);

    // 尾巴：二次贝塞尔
    let tail: Vec<(f64, f64)> = quad_points((316.0, 296.0), (316.0, 348.0), (360.0, 348.0), 60)
        .into_iter()
        .map(|(x, y)| pt(x, y))
        .collect();
    stroke(&mut img, &tail, stroke_width, fg_rgba);

    // 两个向上的三角（填充 + 细描边）
    let triangle_stroke = TRIANGLE_STROKE_WIDTH * scale;
    for corners in [
        [(182.0, 204.0), (182.0, 134.0), (210.0, 204.0)],
        [(330.0, 204.0), (330.0, 134.0), (302.0, 204.0)],
    ] {
        let pts: Vec<(f64, f64)> = corners.iter().map(|&(x, y)| pt(x, y)).collect();
        let pts_f32: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x as f32, y as f32)).collect();
        raster::polygon(&mut img, &pts_f32, fg_rgba);
        let mut closed = pts.clone();
        closed.push(pts[0]);
        stroke(&mut img, &closed, triangle_stroke, fg_rgba);
    }

    let img = raster::resize_lanczos(&img, VIEWBOX as u32, VIEWBOX as u32);
    raster::save_png(&img, &cache_file)?;
    Ok(img)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    /// miu 不依赖任何外部资源，只用 `resources_dir/image` 作缓存目录；
    /// 用临时目录避免污染仓库、也避免读到旧缓存。
    fn temp_resources() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("koipy-miu-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    #[test]
    fn arc_and_quad_point_counts() {
        assert_eq!(arc_points(0.0, 0.0, 1.0, 180.0, 0.0, 120).len(), 121);
        assert_eq!(quad_points((0.0, 0.0), (1.0, 1.0), (2.0, 0.0), 60).len(), 61);
        // 弧起点/终点：180° → (-r,0)，0° → (+r,0)
        let a = arc_points(256.0, 296.0, 60.0, 180.0, 0.0, 120);
        assert!((a[0].0 - 196.0).abs() < 1e-9 && (a[0].1 - 296.0).abs() < 1e-9);
        assert!((a[120].0 - 316.0).abs() < 1e-9 && (a[120].1 - 296.0).abs() < 1e-9);
    }

    #[test]
    fn draw_matches_python_size() {
        let img = draw(&temp_resources()).unwrap();
        // Python oracle: Image.open(...).size == (512, 512)
        assert_eq!(img.dimensions(), (512, 512));
        let opaque = img.pixels().filter(|p| p.0[3] > 0).count();
        assert!(opaque > 100_000, "miu 墨水量过少: {opaque}");
        // 圆角内侧是背景色 #F2793D；四角因圆角保持透明（PIL 同款）
        let top = img.get_pixel(256, 10).0;
        assert!(top[3] > 200 && (top[0] as i32 - 0xF2).abs() < 12 && (top[1] as i32 - 0x79).abs() < 12);
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert_eq!(img.get_pixel(511, 511).0[3], 0);
    }
}
