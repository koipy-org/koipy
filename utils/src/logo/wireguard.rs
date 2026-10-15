//! 对应 `utils/logo/wireguard.py`：加载 Wireguard.png 资源 + ensure_contrast。

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::contrast::ensure_contrast;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

pub fn draw(resources_dir: &Path, background: Option<&str>) -> Result<RgbaImage> {
    let path = resources_dir.join(LOGO_CACHE_DIR).join("Wireguard.png");
    if !path.is_file() {
        return Err(crate::Error::draw(format!(
            "WireGuard logo not found. It should be in the {}",
            path.display()
        )));
    }
    let img = raster::load_png(&path)?;
    ensure_contrast(&img, background)
}
