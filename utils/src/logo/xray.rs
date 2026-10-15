//! 对应 `utils/logo/xray.py`：四块多边形组成的 X 形 logo。

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::contrast::pick_contrast_color_safe;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

pub fn draw(resources_dir: &Path, background: Option<&str>, color: Option<&str>) -> Result<RgbaImage> {
    let fill_color: String = match color {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => pick_contrast_color_safe(background, "#000000", "#FFFFFF", "#000000"),
    };
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "xray",
        &[
            ("background", background.map(str::to_string)),
            ("color", Some(fill_color.clone())),
        ],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let shapes: [[f64; 8]; 4] = [
        [530.0, 530.0, 900.0, 530.0, 650.0, 650.0, 530.0, 1000.0],
        [470.0, 530.0, 470.0, 900.0, 350.0, 650.0, 0.0, 530.0],
        [530.0, 470.0, 530.0, 100.0, 650.0, 350.0, 1000.0, 470.0],
        [470.0, 470.0, 100.0, 470.0, 350.0, 350.0, 470.0, 0.0],
    ];

    let rgb = crate::export::color::getrgb(&fill_color)?;
    let mut img = image::RgbaImage::new(1000, 1000);
    for points in &shapes {
        let poly: Vec<(f32, f32)> = points.chunks(2).map(|c| (c[0] as f32, c[1] as f32)).collect();
        raster::polygon(&mut img, &poly, [rgb[0], rgb[1], rgb[2], 255]);
    }

    raster::save_png(&img, &cache_file)?;
    Ok(img)
}
