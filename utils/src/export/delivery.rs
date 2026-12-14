//! Chooses between photo and document delivery for report images.

use crate::config::model::Pixel;

/// Requires document delivery when either image dimension reaches its threshold.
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
        // The threshold itself requires document delivery.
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
