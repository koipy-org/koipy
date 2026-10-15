//! 对应 `utils/logo/shadowsocks.py`：贝塞尔曲线纸张 logo。

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

fn get_bezier_points(p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64), steps: f64) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(steps as usize + 1);
    for i in 0..=(steps as i64) {
        let t = i as f64 / steps;
        let x = (1.0 - t).powi(3) * p0.0
            + 3.0 * (1.0 - t).powi(2) * t * p1.0
            + 3.0 * (1.0 - t) * t.powi(2) * p2.0
            + t.powi(3) * p3.0;
        let y = (1.0 - t).powi(3) * p0.1
            + 3.0 * (1.0 - t).powi(2) * t * p1.1
            + 3.0 * (1.0 - t) * t.powi(2) * p2.1
            + t.powi(3) * p3.1;
        points.push((x, y));
    }
    points
}

pub fn draw(resources_dir: &Path, reverse: bool, color: Option<&str>, background: Option<&str>) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "shadowsocks",
        &[
            ("background", background.map(str::to_string)),
            ("color", color.map(str::to_string)),
            ("reverse", Some(if reverse { "True" } else { "False" }.to_string())),
        ],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let fill_color: String = if let Some(c) = color.filter(|c| !c.is_empty()) {
        // 非法颜色：原版抛 ValueError
        crate::export::color::getrgb(c)
            .map_err(|_| crate::Error::draw(format!("Invalid color format: {c}. Support hex and RGB strings.")))?;
        c.to_string()
    } else if let Some(bg) = background.filter(|b| !b.is_empty()) {
        let rgb = crate::export::color::getrgb(bg)
            .map_err(|_| crate::Error::draw(format!("Invalid background color format: {bg}.")))?;
        let luminance = 0.2126 * rgb[0] as f64 + 0.7152 * rgb[1] as f64 + 0.0722 * rgb[2] as f64;
        if luminance > 128.0 {
            "#000000".to_string()
        } else {
            "#FFFFFF".to_string()
        }
    } else {
        "#FFFFFF".to_string()
    };

    let base_scale = 1000.0 / 150.0;
    let base_width = 1000i64;
    let base_height = (163.0 * base_scale) as i64;
    let super_scale = 4f64;
    let (width, height) = (base_width as f64 * super_scale, base_height as f64 * super_scale);
    let sc = base_scale * super_scale;

    let fill_rgb = crate::export::color::getrgb(&fill_color)?;
    let fill = [fill_rgb[0], fill_rgb[1], fill_rgb[2], 255];
    let scale_pt = |p: (f64, f64)| -> (f32, f32) { ((p.0 * sc) as f32, (p.1 * sc) as f32) };

    // Subpath 1: M139.7 19 l-24 100.8 s-37-10.5 -50.5-15 l44-53.6 -61 48.2 L7.5 86 z
    let p_l1 = (115.7, 119.8);
    let curve_pts = get_bezier_points(
        p_l1,
        p_l1,
        (115.7 - 37.0, 119.8 - 10.5),
        (115.7 - 50.5, 119.8 - 15.0),
        50.0,
    );
    let mut pts1: Vec<(f32, f32)> = Vec::with_capacity(curve_pts.len() + 4);
    pts1.push(scale_pt((139.7, 19.0)));
    // Python 版 get_bezier_points 内部已乘 base_scale*super_scale，这里 curve_pts 未乘，
    // 由 scale_pt 统一补上（等价）。
    pts1.extend(curve_pts.iter().map(|&p| scale_pt(p)));
    pts1.push(scale_pt((109.2, 51.2)));
    pts1.push(scale_pt((48.2, 99.4)));
    pts1.push(scale_pt((7.5, 86.0)));

    // Subpath 2: m-74.2 97.3 l15.4 5 L65 145 z
    let pts2 = [
        scale_pt((65.5, 116.3)),
        scale_pt((80.9, 121.3)),
        scale_pt((65.0, 145.0)),
    ];

    let mut img = image::RgbaImage::new(width as u32, height as u32);
    raster::polygon(&mut img, &pts1, fill);
    raster::polygon(&mut img, &pts2, fill);

    let img = raster::resize_lanczos(&img, base_width as u32, base_height as u32);
    let img = if reverse { raster::mirror(&img) } else { img };
    raster::save_png(&img, &cache_file)?;
    Ok(img)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn bezier_matches_python_form() {
        // 与 Python get_bezier_points(p0, p1, p2, p3, steps) 同构：t=0 与 t=1 端点精确
        let pts = get_bezier_points((0.0, 0.0), (1.0, 1.0), (2.0, 0.0), (3.0, 3.0), 10.0);
        assert_eq!(pts.len(), 11);
        assert_eq!(pts[0], (0.0, 0.0));
        assert_eq!(pts[10], (3.0, 3.0));
    }
}
