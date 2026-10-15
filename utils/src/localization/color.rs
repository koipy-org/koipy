//! 颜色解析，对应 Python 里 `PIL.ImageColor.getrgb` 被用到的部分。
//!
//! 原版通过 `ImageColor.getrgb(value)` 解析颜色，支持：
//! `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa`、`rgb()` / `rgba()`、
//! `hsl()` / `hsla()`、以及 CSS3 具名颜色。
//! 本模块覆盖同样的输入集合，并统一输出 `#rrggbb`。

/// CSS3 具名颜色表（与 PIL `ImageColor.colormap` 对齐）。
const NAMED_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xF0F8FF),
    ("antiquewhite", 0xFAEBD7),
    ("aqua", 0x00FFFF),
    ("aquamarine", 0x7FFFD4),
    ("azure", 0xF0FFFF),
    ("beige", 0xF5F5DC),
    ("bisque", 0xFFE4C4),
    ("black", 0x000000),
    ("blanchedalmond", 0xFFEBCD),
    ("blue", 0x0000FF),
    ("blueviolet", 0x8A2BE2),
    ("brown", 0xA52A2A),
    ("burlywood", 0xDEB887),
    ("cadetblue", 0x5F9EA0),
    ("chartreuse", 0x7FFF00),
    ("chocolate", 0xD2691E),
    ("coral", 0xFF7F50),
    ("cornflowerblue", 0x6495ED),
    ("cornsilk", 0xFFF8DC),
    ("crimson", 0xDC143C),
    ("cyan", 0x00FFFF),
    ("darkblue", 0x00008B),
    ("darkcyan", 0x008B8B),
    ("darkgoldenrod", 0xB8860B),
    ("darkgray", 0xA9A9A9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xA9A9A9),
    ("darkkhaki", 0xBDB76B),
    ("darkmagenta", 0x8B008B),
    ("darkolivegreen", 0x556B2F),
    ("darkorange", 0xFF8C00),
    ("darkorchid", 0x9932CC),
    ("darkred", 0x8B0000),
    ("darksalmon", 0xE9967A),
    ("darkseagreen", 0x8FBC8F),
    ("darkslateblue", 0x483D8B),
    ("darkslategray", 0x2F4F4F),
    ("darkslategrey", 0x2F4F4F),
    ("darkturquoise", 0x00CED1),
    ("darkviolet", 0x9400D3),
    ("deeppink", 0xFF1493),
    ("deepskyblue", 0x00BFFF),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1E90FF),
    ("firebrick", 0xB22222),
    ("floralwhite", 0xFFFAF0),
    ("forestgreen", 0x228B22),
    ("fuchsia", 0xFF00FF),
    ("gainsboro", 0xDCDCDC),
    ("ghostwhite", 0xF8F8FF),
    ("gold", 0xFFD700),
    ("goldenrod", 0xDAA520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xADFF2F),
    ("grey", 0x808080),
    ("honeydew", 0xF0FFF0),
    ("hotpink", 0xFF69B4),
    ("indianred", 0xCD5C5C),
    ("indigo", 0x4B0082),
    ("ivory", 0xFFFFF0),
    ("khaki", 0xF0E68C),
    ("lavender", 0xE6E6FA),
    ("lavenderblush", 0xFFF0F5),
    ("lawngreen", 0x7CFC00),
    ("lemonchiffon", 0xFFFACD),
    ("lightblue", 0xADD8E6),
    ("lightcoral", 0xF08080),
    ("lightcyan", 0xE0FFFF),
    ("lightgoldenrodyellow", 0xFAFAD2),
    ("lightgray", 0xD3D3D3),
    ("lightgreen", 0x90EE90),
    ("lightgrey", 0xD3D3D3),
    ("lightpink", 0xFFB6C1),
    ("lightsalmon", 0xFFA07A),
    ("lightseagreen", 0x20B2AA),
    ("lightskyblue", 0x87CEFA),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xB0C4DE),
    ("lightyellow", 0xFFFFE0),
    ("lime", 0x00FF00),
    ("limegreen", 0x32CD32),
    ("linen", 0xFAF0E6),
    ("magenta", 0xFF00FF),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66CDAA),
    ("mediumblue", 0x0000CD),
    ("mediumorchid", 0xBA55D3),
    ("mediumpurple", 0x9370DB),
    ("mediumseagreen", 0x3CB371),
    ("mediumslateblue", 0x7B68EE),
    ("mediumspringgreen", 0x00FA9A),
    ("mediumturquoise", 0x48D1CC),
    ("mediumvioletred", 0xC71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xF5FFFA),
    ("mistyrose", 0xFFE4E1),
    ("moccasin", 0xFFE4B5),
    ("navajowhite", 0xFFDEAD),
    ("navy", 0x000080),
    ("oldlace", 0xFDF5E6),
    ("olive", 0x808000),
    ("olivedrab", 0x6B8E23),
    ("orange", 0xFFA500),
    ("orangered", 0xFF4500),
    ("orchid", 0xDA70D6),
    ("palegoldenrod", 0xEEE8AA),
    ("palegreen", 0x98FB98),
    ("paleturquoise", 0xAFEEEE),
    ("palevioletred", 0xDB7093),
    ("papayawhip", 0xFFEFD5),
    ("peachpuff", 0xFFDAB9),
    ("peru", 0xCD853F),
    ("pink", 0xFFC0CB),
    ("plum", 0xDDA0DD),
    ("powderblue", 0xB0E0E6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xFF0000),
    ("rosybrown", 0xBC8F8F),
    ("royalblue", 0x4169E1),
    ("saddlebrown", 0x8B4513),
    ("salmon", 0xFA8072),
    ("sandybrown", 0xF4A460),
    ("seagreen", 0x2E8B57),
    ("seashell", 0xFFF5EE),
    ("sienna", 0xA0522D),
    ("silver", 0xC0C0C0),
    ("skyblue", 0x87CEEB),
    ("slateblue", 0x6A5ACD),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xFFFAFA),
    ("springgreen", 0x00FF7F),
    ("steelblue", 0x4682B4),
    ("tan", 0xD2B48C),
    ("teal", 0x008080),
    ("thistle", 0xD8BFD8),
    ("tomato", 0xFF6347),
    ("turquoise", 0x40E0D0),
    ("violet", 0xEE82EE),
    ("wheat", 0xF5DEB3),
    ("white", 0xFFFFFF),
    ("whitesmoke", 0xF5F5F5),
    ("yellow", 0xFFFF00),
    ("yellowgreen", 0x9ACD32),
];

/// 解析颜色表达式，返回 `#rrggbb`。
pub fn parse(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }

    // 纯 6 位十六进制，无 `#` 前缀
    if value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", value.to_ascii_lowercase()));
    }

    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex(hex);
    }

    let lower = value.to_ascii_lowercase();
    if let Some(inner) = strip_fn(&lower, "rgb") {
        return parse_rgb_tuple(inner);
    }
    if let Some(inner) = strip_fn(&lower, "rgba") {
        return parse_rgb_tuple(inner);
    }
    if let Some(inner) = strip_fn(&lower, "hsl") {
        return parse_hsl_tuple(inner);
    }
    if let Some(inner) = strip_fn(&lower, "hsla") {
        return parse_hsl_tuple(inner);
    }

    named(&lower)
}

/// 具名颜色查询（大小写不敏感）。
pub fn named(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    NAMED_COLORS
        .iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, v)| format!("#{v:06x}"))
}

fn strip_fn<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let rest = value.strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')')?;
    Some(rest)
}

fn parse_hex(hex: &str) -> Option<String> {
    let chars: Vec<char> = hex.chars().collect();
    let nibble = |c: char| c.to_digit(16).map(|v| v as u8);
    match chars.len() {
        3 | 4 => {
            let r = nibble(chars[0])?;
            let g = nibble(chars[1])?;
            let b = nibble(chars[2])?;
            Some(format!("#{:02x}{:02x}{:02x}", r * 17, g * 17, b * 17))
        }
        6 | 8 => {
            let pair = |i: usize| -> Option<u8> {
                let hi = nibble(chars[i])?;
                let lo = nibble(chars[i + 1])?;
                Some(hi * 16 + lo)
            };
            Some(format!("#{:02x}{:02x}{:02x}", pair(0)?, pair(2)?, pair(4)?))
        }
        _ => None,
    }
}

fn parse_rgb_tuple(inner: &str) -> Option<String> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let mut out = [0u8; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = parse_channel(parts[i])?;
    }
    Some(format!("#{:02x}{:02x}{:02x}", out[0], out[1], out[2]))
}

fn parse_channel(text: &str) -> Option<u8> {
    if let Some(pct) = text.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        return Some((v / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8);
    }
    let v: f64 = text.parse().ok()?;
    Some(v.round().clamp(0.0, 255.0) as u8)
}

fn parse_hsl_tuple(inner: &str) -> Option<String> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let h: f64 = parts[0].trim_end_matches("deg").trim().parse().ok()?;
    let s: f64 = parts[1].trim_end_matches('%').trim().parse::<f64>().ok()? / 100.0;
    let l: f64 = parts[2].trim_end_matches('%').trim().parse::<f64>().ok()? / 100.0;
    let (r, g, b) = hsl_to_rgb(h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    Some(format!("#{:02x}{:02x}{:02x}", r, g, b))
}

/// 与 `colorsys.hls_to_rgb` 等价的 HSL→RGB 转换。
fn hsl_to_rgb(h_deg: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = (h_deg.rem_euclid(360.0)) / 360.0;
    let m2 = if l <= 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let m1 = 2.0 * l - m2;
    let channel = |mut h: f64| -> u8 {
        if h < 0.0 {
            h += 1.0;
        }
        if h > 1.0 {
            h -= 1.0;
        }
        let v = if h * 6.0 < 1.0 {
            m1 + (m2 - m1) * h * 6.0
        } else if h * 2.0 < 1.0 {
            m2
        } else if h * 3.0 < 2.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - h) * 6.0
        } else {
            m1
        };
        (v * 255.0).round().clamp(0.0, 255.0) as u8
    };
    (channel(h + 1.0 / 3.0), channel(h), channel(h - 1.0 / 3.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_with_and_without_hash() {
        assert_eq!(parse("ff0000").as_deref(), Some("#ff0000"));
        assert_eq!(parse("#FF0000").as_deref(), Some("#ff0000"));
        assert_eq!(parse("#f00").as_deref(), Some("#ff0000"));
    }

    #[test]
    fn alpha_forms_take_first_three_channels() {
        assert_eq!(parse("#ff000080").as_deref(), Some("#ff0000"));
        assert_eq!(parse("#f008").as_deref(), Some("#ff0000"));
    }

    #[test]
    fn rgb_and_rgba_functions() {
        assert_eq!(parse("rgb(255,0,0)").as_deref(), Some("#ff0000"));
        assert_eq!(parse("rgba(0, 255, 0, 0.5)").as_deref(), Some("#00ff00"));
        assert_eq!(parse("rgb(100%,0%,0%)").as_deref(), Some("#ff0000"));
    }

    #[test]
    fn hsl_function() {
        assert_eq!(parse("hsl(0,100%,50%)").as_deref(), Some("#ff0000"));
        assert_eq!(parse("hsl(120,100%,50%)").as_deref(), Some("#00ff00"));
    }

    #[test]
    fn named_colors_are_case_insensitive() {
        assert_eq!(parse("Red").as_deref(), Some("#ff0000"));
        assert_eq!(parse("rebeccapurple").as_deref(), Some("#663399"));
    }

    #[test]
    fn invalid_inputs_return_none() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("notacolor"), None);
        assert_eq!(parse("rgb(1,2)"), None);
        assert_eq!(parse("#gggggg"), None);
    }
}
