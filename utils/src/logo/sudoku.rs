//! Renders the Sudoku protocol logo.

use std::path::Path;

use image::RgbaImage;

use ab_glyph::ScaleFont;

use crate::Result;
use crate::export::font::KoiFont;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

fn draw_star(surface: &mut RgbaImage, center: (f64, f64), r: f64, color: [u8; 3], rotation: f64) {
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let angle = (rotation + i as f64 * 36.0).to_radians();
        let dist = if i % 2 == 0 { r } else { r * 0.5 };
        let x = center.0 + angle.cos() * dist;
        let y = center.1 + angle.sin() * dist;
        pts.push((x as f32, y as f32));
    }
    raster::polygon(surface, &pts, [color[0], color[1], color[2], 255]);
}

pub fn draw(resources_dir: &Path, reverse: bool) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "sudoku",
        &[("reverse", Some(if reverse { "True" } else { "False" }.to_string()))],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let base_size = 250i64;
    let scale = 8f64;
    let (width, height) = (base_size * 8, base_size * 8);

    let img = RgbaImage::new(width as u32, height as u32);

    // 旋转的九宫格
    let grid_size = (130.0 * scale) as i64;
    let mut grid_img = RgbaImage::new(grid_size as u32, grid_size as u32);

    let pink = crate::export::color::getrgb("#FFB7C5")?;
    let blue = crate::export::color::getrgb("#A0D8EF")?;
    let white = [255u8, 255, 255, 255];

    // 主框（加粗描边）
    raster::rounded_rectangle(
        &mut grid_img,
        0,
        0,
        grid_size - 1,
        grid_size - 1,
        (15.0 * scale) as i64,
        Some(white),
        Some([blue[0], blue[1], blue[2], 255]),
        (8.0 * scale) as i64,
    );

    // 单元格
    let off = (5.0 * scale) as i64;
    let cw = (60.0 * scale) as i64;
    let pink_fill = [pink[0], pink[1], pink[2], 255];
    let blue_fill = [blue[0], blue[1], blue[2], 255];
    raster::rounded_rectangle(
        &mut grid_img,
        off,
        off,
        off + cw,
        off + cw,
        (8.0 * scale) as i64,
        Some(pink_fill),
        None,
        0,
    );
    raster::rounded_rectangle(
        &mut grid_img,
        off + cw,
        off,
        off + cw * 2,
        off + cw,
        (8.0 * scale) as i64,
        Some(blue_fill),
        None,
        0,
    );
    raster::rounded_rectangle(
        &mut grid_img,
        off,
        off + cw,
        off + cw,
        off + cw * 2,
        (8.0 * scale) as i64,
        Some(blue_fill),
        None,
        0,
    );
    raster::rounded_rectangle(
        &mut grid_img,
        off + cw,
        off + cw,
        off + cw * 2,
        off + cw * 2,
        (8.0 * scale) as i64,
        Some(pink_fill),
        None,
        0,
    );

    // Draw the grid as filled strips.
    let line_w = (6.0 * scale) as i64;
    raster::fill_rect(&mut grid_img, off + cw, off, off + cw + line_w, off + cw * 2, white);
    raster::fill_rect(&mut grid_img, off, off + cw, off + cw * 2, off + cw + line_w, white);

    // Rotate the grid five degrees with bilinear interpolation.
    let grid_rotated = crate::export::koi_draw::rotate_bilinear(&grid_img, 5.0, image::Rgba([0, 0, 0, 0]));

    let (gx, gy) = (grid_rotated.width() as i64, grid_rotated.height() as i64);
    let dest_x = (width - gx) / 2;
    let dest_y = (height - gy) / 2;
    let mut img = {
        let mut base = img;
        image::imageops::overlay(&mut base, &grid_rotated, dest_x, dest_y);
        base
    };

    // SUDOKU 文字（带描边）
    let font_path = resources_dir.join("alibaba-Regular.otf");
    let font_bytes = std::fs::read(&font_path).map_err(|e| crate::Error::io(font_path.clone(), e))?;
    let font = KoiFont::from_bytes(font_bytes, (40.0 * scale) as i64)?;
    let text = "SUDOKU";
    let (bw, bh) = font.text_bbox_bottom_right(text);
    let (w, h) = (bw, bh);
    let tx = (width - w) / 2;
    let ty = (height - h) / 2;
    let stroke_w = (4.0 * scale) as i64;
    let stroke = crate::export::color::getrgb("#FFB7C5")?;
    // Approximate the outline with circular offsets.
    for dy in -stroke_w..=stroke_w {
        for dx in -stroke_w..=stroke_w {
            if dx * dx + dy * dy <= stroke_w * stroke_w {
                img_draw_stroke_text(&mut img, tx + dx, ty + dy, text, stroke, &font);
            }
        }
    }
    img_draw_stroke_text(&mut img, tx, ty, text, [255, 255, 255], &font);

    // 装饰星星
    let gold = crate::export::color::getrgb("#FFD700")?;
    let (center_x, center_y) = (width as f64 / 2.0, height as f64 / 2.0);
    draw_star(
        &mut img,
        (center_x - 70.0 * scale, center_y - 50.0 * scale),
        20.0 * scale,
        gold,
        -5.0,
    );

    let img = raster::resize_lanczos(&img, 1000, 1000);
    let img = if reverse { raster::mirror(&img) } else { img };
    raster::save_png(&img, &cache_file)?;
    Ok(img)
}

fn img_draw_stroke_text(img: &mut RgbaImage, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont) {
    let (w, h) = (img.width(), img.height());
    let taken = std::mem::replace(img, RgbaImage::new(w, h));
    let mut canvas = crate::export::Canvas::from_image(taken);
    canvas.draw_str(x, y, text, fill, font, font.scaled().ascent());
    *img = canvas.into_image();
}
