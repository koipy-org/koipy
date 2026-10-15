//! 对应 `utils/logo/surge.py`：渐变圆角条形 logo。

use std::path::Path;

use image::{Rgba, RgbaImage};

use crate::Result;
use crate::logo::contrast::is_light_color;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

pub fn draw(resources_dir: &Path, reverse: bool, color: Option<&str>, background: Option<&str>) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "surge",
        &[
            ("background", background.map(str::to_string)),
            ("color", color.map(str::to_string)),
            ("reverse", Some(if reverse { "True" } else { "False" }.to_string())),
        ],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let (base_w, base_h) = (100i64, 100i64);
    let (width, height) = (base_w as u32 * 10, base_h as u32 * 10);

    let mut c1 = "#2D1E5F".to_string();
    let mut c2 = "#9E6CC3".to_string();
    if let Some(bg) = background.filter(|b| !b.is_empty())
        && let Ok(not_light) = is_light_color(bg).map(|l| !l)
        && not_light
    {
        c1 = "#8D72FF".to_string();
        c2 = "#E4D8FF".to_string();
    }

    let fill_img = if let Some(color) = color.filter(|c| !c.is_empty()) {
        let rgb = crate::export::color::getrgb(color)?;
        RgbaImage::from_pixel(width, height, Rgba([rgb[0], rgb[1], rgb[2], 255]))
    } else {
        let t = crate::export::color::getrgb(&c1)?;
        let b = crate::export::color::getrgb(&c2)?;
        raster::vertical_gradient(width, height, [t[0], t[1], t[2], 255], [b[0], b[1], b[2], 255])
    };

    // 圆角条 mask
    let mut mask = RgbaImage::new(width, height);
    let bars = [
        (20, 55, 8, 15),
        (33, 45, 8, 35),
        (46, 26, 8, 48),
        (59, 20, 8, 35),
        (72, 30, 8, 15),
    ];
    let rx = 4i64;
    for (x, y, w, h) in bars {
        let (x1, y1) = (x * 10, y * 10);
        let (x2, y2) = ((x + w) * 10, (y + h) * 10);
        raster::rounded_rectangle(&mut mask, x1, y1, x2, y2, rx * 10, Some([255, 255, 255, 255]), None, 0);
    }

    let mut result = RgbaImage::from_pixel(width, height, Rgba([0, 0, 0, 0]));
    for (x, y, m) in mask.enumerate_pixels() {
        let cov = m.0[3] as f32 / 255.0;
        if cov <= 0.0 {
            continue;
        }
        let f = fill_img.get_pixel(x, y).0;
        result.put_pixel(
            x,
            y,
            Rgba([
                (f[0] as f32 * cov) as u8,
                (f[1] as f32 * cov) as u8,
                (f[2] as f32 * cov) as u8,
                (f[3] as f32 * cov) as u8,
            ]),
        );
    }

    let result = if reverse { raster::mirror(&result) } else { result };
    raster::save_png(&result, &cache_file)?;
    Ok(result)
}
