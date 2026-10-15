//! 颜色工具：对应 `export.py` 的 `getrgb` 与 `ColorResolver`。

use crate::config::model::Color;
use crate::localization::color as pil_color;
use crate::{Error, Result};

/// 对应 `export.getrgb`：只接受 `#rrggbb` 十六进制，否则报错。
pub fn getrgb(hexcolor: &str) -> Result<[u8; 3]> {
    let body = hexcolor
        .strip_prefix('#')
        .ok_or_else(|| Error::draw("颜色值必须为十六进制"))?;
    let bytes = body.as_bytes();
    if bytes.len() != 6 {
        return Err(Error::draw("颜色值必须为十六进制"));
    }
    let pair = |i: usize| -> Result<u8> {
        let hi = (bytes[i] as char)
            .to_digit(16)
            .ok_or_else(|| Error::draw("颜色值必须为十六进制"))?;
        let lo = (bytes[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| Error::draw("颜色值必须为十六进制"))?;
        Ok((hi * 16 + lo) as u8)
    };
    Ok([pair(0)?, pair(2)?, pair(4)?])
}

/// 对应 `ColorResolver.STYLE_KEY`。
pub const STYLE_KEY: &str = "_cell_styles";

/// 对应 `ColorResolver`：脚本样式单元格背景色的解析。
#[derive(Debug)]
pub struct ColorResolver;

impl ColorResolver {
    fn rgb_to_hex(rgb: [u8; 3]) -> String {
        format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
    }

    /// 对应 `_parse_csv_rgb`：支持 `225,21,210` / `(225, 21, 210)` / `225，21，210`。
    fn parse_csv_rgb(text: &str) -> Option<String> {
        let mut csv_text = text.replace('，', ",").trim().to_string();
        if csv_text.starts_with('(') && csv_text.ends_with(')') {
            csv_text = csv_text[1..csv_text.len() - 1].trim().to_string();
        }
        if !csv_text.contains(',') || csv_text.chars().any(char::is_alphabetic) {
            return None;
        }

        let parts: Vec<&str> = csv_text.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            return None;
        }

        let mut values = [0u8; 3];
        for (i, part) in parts.iter().take(3).enumerate() {
            if part.is_empty() {
                return None;
            }
            // Python `int(float(part))`：截断而非四舍五入。
            let v: f64 = part.parse().ok()?;
            if !v.is_finite() {
                return None;
            }
            let value = v.trunc();
            if !(-0.0..=255.0).contains(&value) {
                return None;
            }
            values[i] = value as u8;
        }
        Some(Self::rgb_to_hex(values))
    }

    fn normalize_hex_text(text: &str) -> &str {
        if text.starts_with('#') {
            return text;
        }
        let is_hex = text.bytes().all(|b| b.is_ascii_hexdigit());
        if is_hex && (text.len() == 3 || text.len() == 6) {
            return text;
        }
        text
    }

    /// 对应 `ColorResolver.normalize_color`：任意输入 → `#rrggbb` 或 `None`。
    pub fn normalize_color(raw: &str) -> Option<String> {
        let text = raw.trim();
        if text.is_empty() {
            return None;
        }

        if let Some(csv_hex) = Self::parse_csv_rgb(text) {
            return Some(csv_hex);
        }

        let text = Self::normalize_hex_text(text);
        pil_color::parse(text)
    }

    /// 对应 `extract_script_style`：只认 `Background` 键，返回 `{"bg": "#rrggbb"}`。
    pub fn extract_script_style(payload: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        let mut out = serde_json::Map::new();
        let Some(obj) = payload.as_object() else {
            return out;
        };
        let Some(bg_raw) = obj.get("Background").and_then(|v| v.as_str()) else {
            return out;
        };
        let Some(bg) = Self::normalize_color(bg_raw) else {
            return out;
        };
        out.insert("bg".to_string(), serde_json::Value::String(bg));
        out
    }

    /// 对应 `get_cell_style`：取 `style_map[key][row]`（可选再取 `[slave]`）。
    pub fn get_cell_style<'a>(
        style_map: &'a serde_json::Value,
        key: &str,
        row: usize,
        slave: Option<usize>,
    ) -> &'a serde_json::Value {
        let Some(col_styles) = style_map.get(key) else {
            return &serde_json::Value::Null;
        };
        let Some(rows) = col_styles.as_array() else {
            return &serde_json::Value::Null;
        };
        let Some(row_style) = rows.get(row) else {
            return &serde_json::Value::Null;
        };
        match slave {
            None => row_style,
            Some(slave) => match row_style {
                serde_json::Value::Array(list) => list.get(slave).unwrap_or(&serde_json::Value::Null),
                // Python: `elif slave == 0 and isinstance(row_style, dict)`
                _ if slave == 0 && row_style.is_object() => row_style,
                _ => &serde_json::Value::Null,
            },
        }
    }

    /// 对应 `resolve_background_color`：脚本样式命中则覆盖背景色。
    pub fn resolve_background_color(
        style_map: &serde_json::Value,
        key: &str,
        row: usize,
        fallback: &Color,
        slave: Option<usize>,
    ) -> Color {
        let style = Self::get_cell_style(style_map, key, row, slave);
        let Some(bg_raw) = style.get("bg").and_then(|v| v.as_str()) else {
            return fallback.clone();
        };
        let Some(bg) = Self::normalize_color(bg_raw) else {
            return fallback.clone();
        };
        Color {
            value: bg.clone(),
            end_color: bg,
            alpha: fallback.alpha,
            ..Color::default()
        }
    }
}

/// 对应 Python `Color.__eq__`：逐字段比较（`DictCFG` 子类重写了相等语义）。
pub(crate) fn color_eq(a: &crate::config::model::Color, b: &crate::config::model::Color) -> bool {
    a.label == b.label && a.name == b.name && a.value == b.value && a.alpha == b.alpha && a.end_color == b.end_color
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn getrgb_strict_hex() {
        assert_eq!(getrgb("#ffffff").unwrap(), [255, 255, 255]);
        assert_eq!(getrgb("#E1E1E1").unwrap(), [225, 225, 225]);
        assert!(getrgb("ffffff").is_err());
        assert!(getrgb("#fff").is_err());
        assert!(getrgb("#gggggg").is_err());
    }

    #[test]
    fn normalize_color_csv_forms() {
        assert_eq!(ColorResolver::normalize_color("225,21,210").as_deref(), Some("#e115d2"));
        assert_eq!(
            ColorResolver::normalize_color("(225, 21, 210)").as_deref(),
            Some("#e115d2")
        );
        assert_eq!(
            ColorResolver::normalize_color("225，21，210").as_deref(),
            Some("#e115d2")
        );
    }

    #[test]
    fn normalize_color_misc() {
        assert_eq!(ColorResolver::normalize_color("#FF0000").as_deref(), Some("#ff0000"));
        assert_eq!(ColorResolver::normalize_color("FF0000").as_deref(), Some("#ff0000"));
        assert_eq!(ColorResolver::normalize_color("red").as_deref(), Some("#ff0000"));
        assert_eq!(ColorResolver::normalize_color("notacolor"), None);
        assert_eq!(ColorResolver::normalize_color("  "), None);
        assert_eq!(ColorResolver::normalize_color("256,0,0"), None);
    }

    #[test]
    fn resolve_background_fallback() {
        let fallback = Color {
            value: "#bee47e".into(),
            alpha: 128,
            ..Color::default()
        };
        let empty = serde_json::Value::Object(serde_json::Map::new());
        let got = ColorResolver::resolve_background_color(&empty, "k", 0, &fallback, None);
        assert_eq!(got.value, "#bee47e");
        assert_eq!(got.alpha, 128);
    }
}
