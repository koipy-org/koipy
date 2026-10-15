//! 对应 `utils/logo/hysteria.py`：橙色斜杠 + 反色字母 H。

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::contrast::pick_contrast_color_safe;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

pub fn draw(resources_dir: &Path, background: Option<&str>) -> Result<RgbaImage> {
    let color2 = pick_contrast_color_safe(background, "#000000", "#FFFFFF", "#000000");
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "hysteria",
        &[
            ("background", background.map(str::to_string)),
            ("color2", Some(color2.clone())),
        ],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let (base_width, base_height) = (442i64, 323i64);
    let scale = 8f64;
    let (width, height) = (base_width as f64 * scale, base_height as f64 * scale);

    let color2_rgb = crate::export::color::getrgb(&color2)?;
    let color1_rgb = crate::export::color::getrgb("#ffbc00")?;
    let c2 = [color2_rgb[0], color2_rgb[1], color2_rgb[2], 255];
    let c1 = [color1_rgb[0], color1_rgb[1], color1_rgb[2], 255];

    let polys_black: [Vec<f64>; 4] = [
        vec![
            72.8, 140.45, 60.1, 285.55, 102.51, 285.55, 111.5, 182.86, 111.54, 182.86, 115.21, 140.45, 72.8, 140.45,
        ],
        vec![
            124.16, 37.75, 81.76, 37.75, 76.19, 101.36, 118.59, 101.36, 124.16, 37.75,
        ],
        vec![
            318.36, 285.56, 360.44, 285.56, 366.01, 221.95, 323.9, 221.95, 318.36, 285.56,
        ],
        vec![
            382.09, 37.76, 340.0, 37.76, 329.16, 161.66, 221.09, 161.66, 206.95, 323.31, 292.78, 201.84, 438.67,
            201.84, 442.19, 161.66, 371.25, 161.66, 382.09, 37.76,
        ],
    ];
    let poly_orange: Vec<f64> = vec![
        149.41, 121.47, 3.52, 121.47, 0.0, 161.66, 221.09, 161.66, 235.23, 0.0, 149.41, 121.47,
    ];

    let scale_points = |list: &[f64]| -> Vec<(f32, f32)> {
        list.chunks(2)
            .map(|c| ((c[0] * scale) as f32, (c[1] * scale) as f32))
            .collect()
    };

    let mut img = image::RgbaImage::new(width as u32, height as u32);
    for p in &polys_black {
        raster::polygon(&mut img, &scale_points(p), c2);
    }
    raster::polygon(&mut img, &scale_points(&poly_orange), c1);

    let img = raster::resize_lanczos(&img, base_width as u32, base_height as u32);
    raster::save_png(&img, &cache_file)?;
    Ok(img)
}
