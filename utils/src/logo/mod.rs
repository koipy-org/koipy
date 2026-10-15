//! 协议 logo：对应 `utils/logo/*`（Python）。
//!
//! - [`contrast`]：亮度对比与描边
//! - [`raster`]：多边形/圆角矩形/膨胀等栅格原语
//! - 各协议文件：`xray` / `hysteria` / `shadowsocks` / `ssh` / `surge` /
//!   `sudoku` / `vmess` / `wireguard` / `miu`
//!
//! 像素级与 PIL 不一致（自绘栅格），仅保证尺寸、缓存命名与选择逻辑一致；
//! 缩放统一用 CatmullRom 近似 PIL 的 LANCZOS（已批准差异候选）。

pub mod contrast;
pub mod hysteria;
pub mod miu;
pub mod raster;
pub mod shadowsocks;
pub mod ssh;
pub mod sudoku;
pub mod surge;
pub mod vmess;
pub mod wireguard;
pub mod xray;

use std::path::{Path, PathBuf};

use crate::Result;

/// 对应 `Logo` 类的静态映射：`shadowsocksr` 复用 `shadowsocks`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogoKind {
    Shadowsocks,
    Vmess,
    Hysteria,
    Xray,
    Wireguard,
    Miu,
    Ssh,
    Sudoku,
    Surge,
}

impl LogoKind {
    /// 对应 `_draw_type` 里的选择链（顺序敏感，注意 `in` 与 `==` 的差别）。
    /// 返回 logo 种类与 `logosize` 缩放（sudoku/snell 为 1.5）。
    pub fn resolve(content_lower: &str) -> Option<(Self, f64)> {
        if content_lower.contains("vless") {
            Some((Self::Xray, 1.0))
        } else if content_lower.contains("hysteria") {
            Some((Self::Hysteria, 1.0))
        } else if content_lower == "shadowsocks" || content_lower == "shadowsocksr" {
            // 两者都画 shadowsocks logo；shadowsocksr 的镜像/配色由调用方传参区分
            Some((Self::Shadowsocks, 1.0))
        } else if content_lower == "vmess" {
            Some((Self::Vmess, 1.0))
        } else if content_lower == "wireguard" {
            Some((Self::Wireguard, 1.0))
        } else if content_lower == "miu" {
            Some((Self::Miu, 1.0))
        } else if content_lower == "ssh" {
            Some((Self::Ssh, 1.0))
        } else if content_lower == "sudoku" {
            Some((Self::Sudoku, 1.5))
        } else if content_lower.contains("snell") {
            Some((Self::Surge, 1.5))
        } else {
            None
        }
    }

    /// 绘制 logo（`shadowsocksr` 语义 = `shadowsocks.draw(reverse=True, color="#e482a3")`）。
    pub fn draw(&self, resources_dir: &Path, background: Option<&str>, is_shadowsocksr: bool) -> Result<RgbaImage> {
        match self {
            Self::Shadowsocks if is_shadowsocksr => shadowsocks::draw(resources_dir, false, Some("#e482a3"), None),
            Self::Shadowsocks => shadowsocks::draw(resources_dir, false, None, background),
            Self::Vmess => vmess::draw(resources_dir, background),
            Self::Hysteria => hysteria::draw(resources_dir, background),
            Self::Xray => xray::draw(resources_dir, background, None),
            Self::Wireguard => wireguard::draw(resources_dir, background),
            Self::Miu => miu::draw(resources_dir),
            Self::Ssh => ssh::draw(resources_dir, false, None),
            Self::Sudoku => sudoku::draw(resources_dir, false),
            Self::Surge => surge::draw(resources_dir, false, None, background),
        }
    }
}

use image::RgbaImage;

/// 对应各文件的 `_get_cache_file_name`：
/// `parts = [name] + [f"{k}_{fmt(v)}" for k, v in sorted(kwargs) if v is not None]`，
/// `fmt` 把 `#`/`,` 删成 `_`、空格/括号删除，最后拼 `.png`。
///
/// `params` 需按 Python `str()` 形态给出（bool 用 `True`/`False`）。
pub fn cache_file_path(logos_dir: &Path, name: &str, params: &[(&str, Option<String>)]) -> PathBuf {
    let mut pairs: Vec<(&str, String)> = params
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| (*k, v.clone())))
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let mut parts = vec![name.to_string()];
    for (k, v) in pairs {
        let value_str = v.replace(['#', '(', ')'], "").replace([' ', ','], "_");
        parts.push(format!("{k}_{value_str}"));
    }
    logos_dir.join(format!("{}.png", parts.join("_")))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn resolve_matches_python_chain() {
        assert_eq!(LogoKind::resolve("vless/tcp"), Some((LogoKind::Xray, 1.0)));
        assert_eq!(LogoKind::resolve("hysteria2"), Some((LogoKind::Hysteria, 1.0)));
        assert_eq!(LogoKind::resolve("shadowsocks"), Some((LogoKind::Shadowsocks, 1.0)));
        assert_eq!(LogoKind::resolve("shadowsocksr"), Some((LogoKind::Shadowsocks, 1.0)));
        assert_eq!(LogoKind::resolve("vmess"), Some((LogoKind::Vmess, 1.0)));
        assert_eq!(LogoKind::resolve("wireguard"), Some((LogoKind::Wireguard, 1.0)));
        assert_eq!(LogoKind::resolve("miu"), Some((LogoKind::Miu, 1.0)));
        assert_eq!(LogoKind::resolve("ssh"), Some((LogoKind::Ssh, 1.0)));
        assert_eq!(LogoKind::resolve("sudoku"), Some((LogoKind::Sudoku, 1.5)));
        assert_eq!(LogoKind::resolve("snell-v4"), Some((LogoKind::Surge, 1.5)));
        assert_eq!(LogoKind::resolve("trojan"), None);
        // 「in」语义：包含即命中，优先级按链顺序
        assert_eq!(LogoKind::resolve("xray-vless"), Some((LogoKind::Xray, 1.0)));
        assert_eq!(LogoKind::resolve("ssh"), Some((LogoKind::Ssh, 1.0)));
    }

    #[test]
    fn cache_name_matches_python() {
        let dir = Path::new("/tmp/img");
        // Python: _get_cache_file_name("xray", background="#aed0ee", color="#000000")
        let p = cache_file_path(
            dir,
            "xray",
            &[
                ("background", Some("#aed0ee".into())),
                ("color", Some("#000000".into())),
            ],
        );
        assert_eq!(p, dir.join("xray_background_aed0ee_color_000000.png"));
        // None 参数被跳过；True 的 Python str 形态
        let p2 = cache_file_path(
            dir,
            "shadowsocks",
            &[("background", None), ("color", None), ("reverse", Some("True".into()))],
        );
        assert_eq!(p2, dir.join("shadowsocks_reverse_True.png"));
    }
}
