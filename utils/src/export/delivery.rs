//! 图片投递形态判定，对应 Python `bot/check.py::ImageDeliveryPolicy`。
//!
//! 原版在把渲染结果交给 Telegram 之前，用 `image.pixelThreshold`（`WxH`）决定
//! 「发照片」还是「发文件」：超过阈值就按文档发送（原图、不压缩），
//! 否则按照片发送（TG 客户端会压缩并自动下载，视觉体验更好）。

use crate::config::model::Pixel;

/// 对应 `ImageDeliveryPolicy.requires_document(size, force_document, pixel_threshold)`。
///
/// - `force_document` 为真（如 mp4 视频）→ 直接按文档；
/// - 尺寸未知或非法（宽/高 ≤ 0）→ 按文档（原版同样保守处理）；
/// - 否则读 `pixelThreshold`（缺省 `2500x3500`）：**宽或高 ≥ 阈值** → 按文档。
pub fn requires_document(size: Option<(u32, u32)>, force_document: bool, pixel_threshold: &str) -> bool {
    if force_document {
        return true;
    }
    let Some((width, height)) = size else {
        return true;
    };
    if width == 0 || height == 0 {
        return true;
    }
    let pixel = Pixel::from_threshold(pixel_threshold);
    let (pw, ph) = (pixel.width.max(0) as u64, pixel.height.max(0) as u64);
    width as u64 >= pw || height as u64 >= ph
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    #[test]
    fn force_document_wins() {
        assert!(requires_document(Some((10, 10)), true, "2500x3500"));
    }

    #[test]
    fn unknown_or_zero_size_is_document() {
        assert!(requires_document(None, false, "2500x3500"));
        assert!(requires_document(Some((0, 100)), false, "2500x3500"));
    }

    #[test]
    fn below_threshold_is_photo() {
        assert!(!requires_document(Some((1200, 900)), false, "2500x3500"));
        // 边界：等于阈值按文档（原版是 `>=`）。
        assert!(requires_document(Some((2500, 900)), false, "2500x3500"));
        assert!(requires_document(Some((1200, 3500)), false, "2500x3500"));
    }

    #[test]
    fn invalid_threshold_falls_back_to_default() {
        // 非法阈值 → `Pixel` 保留默认 2500x3500。
        assert!(!requires_document(Some((1000, 1000)), false, "not-a-size"));
        assert!(requires_document(Some((3000, 1000)), false, "not-a-size"));
    }
}
