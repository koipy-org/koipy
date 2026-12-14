//! Keeps protocol logos visible against different backgrounds.

use image::{Rgba, RgbaImage};

use crate::Result;
use crate::export::color::getrgb;

fn luminance(rgb: [u8; 3]) -> f64 {
    let (r, g, b) = (rgb[0], rgb[1], rgb[2]);
    0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64
}

/// Checks whether a color has high luminance.
pub fn is_light_color(color: &str) -> Result<bool> {
    Ok(luminance(getrgb(color)?) > 128.0)
}

/// Chooses a contrasting foreground for the background.
pub fn pick_contrast_color(background: &str, light: &str, dark: &str) -> Result<String> {
    if is_light_color(background)? {
        Ok(dark.to_string())
    } else {
        Ok(light.to_string())
    }
}

/// Falls back to the default color for missing or invalid backgrounds.
pub fn pick_contrast_color_safe(background: Option<&str>, default: &str, light: &str, dark: &str) -> String {
    let Some(bg) = background else {
        return default.to_string();
    };
    if bg.is_empty() {
        return default.to_string();
    }
    pick_contrast_color(bg, light, dark).unwrap_or_else(|_| default.to_string())
}

/// Calculates the average brightness of a logo.
fn average_logo_luminance(img: &RgbaImage) -> f64 {
    let mut total_luminance = 0.0f64;
    let mut total_alpha = 0i64;
    for p in img.pixels() {
        let a = p.0[3];
        if a == 0 {
            continue;
        }
        total_luminance += luminance([p.0[0], p.0[1], p.0[2]]) * a as f64;
        total_alpha += a as i64;
    }
    if total_alpha == 0 {
        return 0.0;
    }
    total_luminance / total_alpha as f64
}

fn has_low_contrast(img: &RgbaImage, background: &str, min_delta: f64) -> Result<bool> {
    let bg_luminance = luminance(getrgb(background)?);
    let fg_luminance = average_logo_luminance(img);
    Ok((bg_luminance - fg_luminance).abs() < min_delta)
}

/// Adds an outline to separate the logo from its background.
pub fn add_contrast_outline(img: &RgbaImage, background: &str) -> Result<RgbaImage> {
    let rgba = img.clone();
    let alpha = rgba.pixels().map(|p| p.0[3]).collect::<Vec<u8>>();
    let stroke = (((rgba.width().min(rgba.height()) as f64) * 0.008) as i64).max(1);
    let kernel = (stroke * 2 + 1) as u32;
    let expanded = crate::logo::raster::max_filter_alpha(&rgba, kernel);
    // outline_alpha = max(0, expanded - alpha) * 1.6，clamp 255
    let outline_alpha: Vec<u8> = alpha
        .iter()
        .zip(expanded.pixels())
        .map(|(a, p)| {
            let d = (p.0[3] as i64 - *a as i64).max(0);
            ((d as f64 * 1.6) as i64).min(255) as u8
        })
        .collect();
    let outline_color = getrgb(&pick_contrast_color(background, "#FFFFFF", "#000000")?)?;
    let mut outline = RgbaImage::from_pixel(
        rgba.width(),
        rgba.height(),
        Rgba([outline_color[0], outline_color[1], outline_color[2], 0]),
    );
    for (i, p) in outline.pixels_mut().enumerate() {
        p.0[3] = outline_alpha[i];
    }
    // Place the logo on top of its outline.
    let mut base = outline;
    image::imageops::overlay(&mut base, &rgba, 0, 0);
    Ok(base)
}

/// Improves visibility when logo contrast is low.
pub fn ensure_contrast(img: &RgbaImage, background: Option<&str>) -> Result<RgbaImage> {
    let rgba = img.clone();
    let Some(bg) = background else {
        return Ok(rgba);
    };
    if bg.is_empty() {
        return Ok(rgba);
    }
    match has_low_contrast(&rgba, bg, 80.0) {
        Ok(false) => Ok(rgba),
        Ok(true) => add_contrast_outline(&rgba, bg),
        Err(_) => Ok(rgba),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn light_dark_picking() {
        assert!(is_light_color("#FFFFFF").unwrap());
        assert!(!is_light_color("#000000").unwrap());
        assert_eq!(pick_contrast_color("#FFFFFF", "#FFFFFF", "#000000").unwrap(), "#000000");
        assert_eq!(
            pick_contrast_color_safe(None, "#123456", "#FFFFFF", "#000000"),
            "#123456"
        );
        assert_eq!(
            pick_contrast_color_safe(Some(""), "#abcdef", "#FFFFFF", "#000000"),
            "#abcdef"
        );
        assert_eq!(
            pick_contrast_color_safe(Some("not-a-color"), "#abc", "#FFFFFF", "#000000"),
            "#abc"
        );
    }

    #[test]
    fn outline_keeps_size_and_adds_ring() {
        let mut img = RgbaImage::new(20, 20);
        crate::logo::raster::fill_rect(&mut img, 5, 5, 15, 15, [0, 0, 0, 255]);
        let outlined = add_contrast_outline(&img, "#FFFFFF").unwrap();
        assert_eq!(outlined.dimensions(), (20, 20));
        // 描边在原 logo 外缘出现
        assert!(outlined.get_pixel(4, 10).0[3] > 0);
        // 原 logo 内部仍是黑色
        assert_eq!(outlined.get_pixel(10, 10).0, [0, 0, 0, 255]);
    }
}
