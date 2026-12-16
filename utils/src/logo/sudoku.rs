//! Renders the Sudoku paper plane logo.

use std::path::Path;

use image::{Rgba, RgbaImage};

use crate::Result;
use crate::logo::raster;

const OUTPUT_SIZE: u32 = 1000;
const PINK: [u8; 4] = [245, 169, 184, 255];
const BLUE: [u8; 4] = [91, 206, 250, 255];
const WHITE: [u8; 4] = [255; 4];

pub fn draw(resources_dir: &Path, reverse: bool) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join("image"),
        "sudoku_plane",
        &[("reverse", Some(if reverse { "True" } else { "False" }.to_string()))],
    );
    if cache_file.is_file()
        && let Ok(img) = raster::load_png(&cache_file)
    {
        return Ok(img);
    }

    let img = render(OUTPUT_SIZE);
    let img = if reverse { raster::mirror(&img) } else { img };
    if let Err(error) = raster::save_png(&img, &cache_file) {
        tracing::warn!(%error, "Failed to cache Sudoku logo");
    }
    Ok(img)
}

/// Renders the plane directly at the requested size without accessing the disk cache.
pub(crate) fn render(size: u32) -> RgbaImage {
    let scale = i64::from(size.div_ceil(256).clamp(1, 4));
    let side = 512 * scale;
    // Keep the transparent corners pink to avoid dark fringes after resizing.
    let clear = Rgba([PINK[0], PINK[1], PINK[2], 0]);
    let mut img = RgbaImage::from_pixel(side as u32, side as u32, clear);
    raster::rounded_rectangle(&mut img, 0, 0, side, side, 115 * scale, Some(PINK), None, 0);

    let vertex = |x: i64, y: i64| ((x * scale) as f32, (y * scale) as f32);
    let nose = vertex(420, 120);
    let fold = vertex(230, 300);
    raster::polygon(&mut img, &[vertex(110, 256), nose, vertex(280, 430), fold], BLUE);
    raster::polygon(&mut img, &[fold, nose, vertex(350, 320)], WHITE);

    for trail in [[(60, 280), (100, 270)], [(80, 350), (180, 320)]] {
        let points = trail.map(|(x, y)| ((x * scale) as f64, (y * scale) as f64));
        raster::line(&mut img, &points, (20 * scale) as f64, WHITE);
    }

    raster::resize_lanczos(&img, size, size)
}
