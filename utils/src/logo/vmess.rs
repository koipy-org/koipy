//! Renders the VMess protocol logo.

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::contrast::ensure_contrast;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

pub fn draw(resources_dir: &Path, background: Option<&str>) -> Result<RgbaImage> {
    let path = resources_dir.join(LOGO_CACHE_DIR).join("v2ray.png");
    if !path.is_file() {
        return Err(crate::Error::draw(format!(
            "Vmess logo not found. It should be in the {}",
            path.display()
        )));
    }
    let img = raster::load_png(&path)?;
    ensure_contrast(&img, background)
}
