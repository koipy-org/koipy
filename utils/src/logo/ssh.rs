//! 对应 `utils/logo/ssh.py`：从 SVG path 数据解析多边形并绘制。

use std::path::Path;

use image::RgbaImage;

use crate::Result;
use crate::logo::raster;

const LOGO_CACHE_DIR: &str = "image";

/// 对应 `get_bezier_points`（steps=10，注意这里**不**做缩放）。
pub fn get_bezier_points(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    steps: f64,
) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(steps as usize + 1);
    for i in 0..=(steps as i64) {
        let t = i as f64 / steps;
        let x = (1.0 - t).powi(3) * p0.0
            + 3.0 * (1.0 - t).powi(2) * t * p1.0
            + 3.0 * (1.0 - t) * t.powi(2) * p2.0
            + t.powi(3) * p3.0;
        let y = (1.0 - t).powi(3) * p0.1
            + 3.0 * (1.0 - t).powi(2) * t * p1.1
            + 3.0 * (1.0 - t) * t.powi(2) * p2.1
            + t.powi(3) * p3.1;
        points.push((x, y));
    }
    points
}

/// 对应 `re.findall(r"[a-zA-Z]|-?\d*\.\d+|-?\d+", path_data)`。
/// 字母每次产出一个单字符 token（正则交替无 `+`）；数字分整数/小数两种形态。
fn tokenize(path_data: &str) -> Vec<String> {
    let chars: Vec<char> = path_data.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphabetic() {
            tokens.push(c.to_string());
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '-' || c == '.' {
            let start = i;
            if c == '-' {
                i += 1;
            }
            let digits_start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let has_integer_part = i > digits_start;
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1; // '.'
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                tokens.push(chars[start..i].iter().collect());
            } else if has_integer_part {
                tokens.push(chars[start..i].iter().collect());
            } else {
                // 无数字可匹配（如孤立 '-' 或 '.'），正则在此处不产出 token
                i = start + 1;
            }
            continue;
        }
        i += 1;
    }
    tokens
}

/// 对应 `parse_svg_path`：把 SVG path 数据切成多边形集合。
///
/// 逐语句复刻 Python 版状态机（含已知怪癖：`T`/`Q` 未实现走 unknown 跳过；
/// `Z` 后跟裸数字会原地打转 —— 实际数据不会出现）。
pub fn parse_svg_path(path_data: &str) -> Vec<Vec<(f64, f64)>> {
    let tokens: Vec<String> = tokenize(path_data);
    let mut current_poly: Vec<(f64, f64)> = Vec::new();
    let mut polygons: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current_pos = (0.0f64, 0.0f64);
    let mut last_control_pt: Option<(f64, f64)> = None;
    let mut i = 0usize;
    let mut cmd = ' ';

    let get_num = |tokens: &[String], i: &mut usize| -> Option<f64> {
        if *i >= tokens.len() {
            return None;
        }
        let val = tokens[*i].as_str();
        if val.chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        *i += 1;
        val.parse::<f64>().ok().or(Some(0.0))
    };

    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok.chars().count() == 1 && tok.chars().all(|c| c.is_ascii_alphabetic()) {
            cmd = tok.chars().next().unwrap_or(' ');
            i += 1;
            if !matches!(cmd.to_ascii_uppercase(), 'S' | 'C' | 'T' | 'Q') {
                last_control_pt = None;
            }
        }

        let upper = cmd.to_ascii_uppercase();
        let lower = cmd.is_ascii_lowercase();
        match upper {
            'M' => {
                let (Some(x), Some(y)) = (get_num(&tokens, &mut i), get_num(&tokens, &mut i)) else {
                    break;
                };
                let (x, y) = if lower {
                    (x + current_pos.0, y + current_pos.1)
                } else {
                    (x, y)
                };
                current_pos = (x, y);
                if !current_poly.is_empty() {
                    polygons.push(std::mem::take(&mut current_poly));
                }
                current_poly = vec![current_pos];
                cmd = if lower { 'l' } else { 'L' };
                last_control_pt = None;
            }
            'L' => {
                let (Some(x), Some(y)) = (get_num(&tokens, &mut i), get_num(&tokens, &mut i)) else {
                    break;
                };
                let (x, y) = if lower {
                    (x + current_pos.0, y + current_pos.1)
                } else {
                    (x, y)
                };
                current_pos = (x, y);
                current_poly.push(current_pos);
                last_control_pt = None;
            }
            'H' => {
                let Some(x) = get_num(&tokens, &mut i) else { break };
                let x = if lower { x + current_pos.0 } else { x };
                current_pos = (x, current_pos.1);
                current_poly.push(current_pos);
                last_control_pt = None;
            }
            'V' => {
                let Some(y) = get_num(&tokens, &mut i) else { break };
                let y = if lower { y + current_pos.1 } else { y };
                current_pos = (current_pos.0, y);
                current_poly.push(current_pos);
                last_control_pt = None;
            }
            'C' => {
                let (x1, y1, x2, y2, x, y) = (
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                );
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (x1, y1, x2, y2, x, y) else {
                    break;
                };
                let (x1, y1, x2, y2, x, y) = if lower {
                    (
                        x1 + current_pos.0,
                        y1 + current_pos.1,
                        x2 + current_pos.0,
                        y2 + current_pos.1,
                        x + current_pos.0,
                        y + current_pos.1,
                    )
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                let p0 = current_pos;
                let pts = get_bezier_points(p0, (x1, y1), (x2, y2), (x, y), 10.0);
                current_poly.extend(pts.into_iter().skip(1));
                current_pos = (x, y);
                last_control_pt = Some((x2, y2));
            }
            'S' => {
                let (x2, y2, x, y) = (
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                    get_num(&tokens, &mut i),
                );
                let (Some(x2), Some(y2), Some(x), Some(y)) = (x2, y2, x, y) else {
                    break;
                };
                let (x2, y2, x, y) = if lower {
                    (
                        x2 + current_pos.0,
                        y2 + current_pos.1,
                        x + current_pos.0,
                        y + current_pos.1,
                    )
                } else {
                    (x2, y2, x, y)
                };
                let p0 = current_pos;
                let (x1, y1) = match last_control_pt {
                    Some(lc) => (2.0 * p0.0 - lc.0, 2.0 * p0.1 - lc.1),
                    None => p0,
                };
                let pts = get_bezier_points(p0, (x1, y1), (x2, y2), (x, y), 10.0);
                current_poly.extend(pts.into_iter().skip(1));
                current_pos = (x, y);
                last_control_pt = Some((x2, y2));
            }
            'Z' => {
                if !current_poly.is_empty() {
                    polygons.push(std::mem::take(&mut current_poly));
                }
            }
            _ => {}
        }
    }
    if !current_poly.is_empty() {
        polygons.push(current_poly);
    }
    polygons
}

/// ssh.py 里的三条真实 path 数据（逐字一致，公开供差分测试）。
pub const SSH_PATHS: [&str; 3] = [
    "m 229.29311,801.47903 c -1.86667,1.86667 -2.33334,5.60001 0,7.93334 29.86669,29.40002 71.86672,46.20004 114.33341,46.20004 70.93338,0 115.73342,-42.93337 115.73342,-96.13341 0,-47.13336 -28.46669,-72.33338 -65.33338,-88.20006 l -41.53337,-17.26668 c -26.13335,-10.73334 -44.80003,-18.20001 -44.80003,-37.33335 0,-18.20002 14.46668,-29.86669 42.00003,-29.86669 24.73335,0 43.40003,8.86667 62.53338,24.73335 2.8,2.33333 6.53334,1.4 8.40001,-0.93334 l 27.53335,-34.53335 c 1.86667,-1.86667 1.86667,-5.60001 -0.46667,-7.93334 -24.73335,-24.73335 -61.13338,-40.13336 -98.00007,-40.13336 -62.06671,0 -108.26674,39.20002 -108.26674,91.46673 0,48.0667 34.06669,73.26671 64.86671,86.33339 l 42.00003,18.20001 c 28.46669,12.13335 43.8667,18.66668 43.8667,39.6667 0,19.60001 -14.46668,33.60002 -47.60003,33.60002 -26.13336,0 -54.13338,-13.53334 -75.13339,-33.13336 -2.8,-2.33333 -6.53334,-1.86666 -8.40001,0.46667 z",
    "m 476.15874,801.47903 c -1.86667,1.86667 -2.33334,5.60001 0,7.93334 29.86669,29.40002 71.86672,46.20004 114.33341,46.20004 70.93339,0 115.73342,-42.93337 115.73342,-96.13341 0,-47.13336 -28.46669,-72.33338 -65.33338,-88.20006 l -41.53336,-17.26668 c -26.13336,-10.73334 -44.80004,-18.20001 -44.80004,-37.33335 0,-18.20002 14.46668,-29.86669 42.00003,-29.86669 24.73335,0 43.40003,8.86667 62.53338,24.73335 2.8,2.33333 6.53334,1.4 8.40001,-0.93334 l 27.53335,-34.53335 c 1.86667,-1.86667 1.86667,-5.60001 -0.46667,-7.93334 -24.73335,-24.73335 -61.13337,-40.13336 -98.00007,-40.13336 -62.06671,0 -108.26674,39.20002 -108.26674,91.46673 0,48.0667 34.06669,73.26671 64.86671,86.33339 l 42.00003,18.20001 c 28.46669,12.13335 43.8667,18.66668 43.8667,39.6667 0,19.60001 -14.46668,33.60002 -47.60003,33.60002 -26.13335,0 -54.13337,-13.53334 -75.13339,-33.13336 -2.8,-2.33333 -6.53334,-1.86666 -8.40001,0.46667 z",
    "m 749.62476,844.4124 c 0,2.33333 2.33333,5.6 6.06667,5.6 h 54.13337 c 2.33334,0 5.6,-1.86667 5.6,-5.6 V 714.67897 H 927.89155 V 844.4124 c 0,2.33333 1.86667,5.6 5.6,5.6 h 54.13337 c 2.33334,0 6.06668,-1.86667 6.06668,-5.6 V 539.21218 c 0,-2.33333 -2.33334,-5.6 -6.06668,-5.6 h -54.13337 c -2.33333,0 -5.6,1.86667 -5.6,5.6 V 655.87893 H 815.4248 V 539.21218 c 0,-2.33333 -1.86666,-5.6 -5.6,-5.6 h -54.13337 c -2.33334,0 -6.06667,1.86667 -6.06667,5.6 z",
];

pub fn draw(resources_dir: &Path, reverse: bool, color: Option<&str>) -> Result<RgbaImage> {
    let cache_file = crate::logo::cache_file_path(
        &resources_dir.join(LOGO_CACHE_DIR),
        "ssh",
        &[
            ("color", color.map(str::to_string)),
            ("reverse", Some(if reverse { "True" } else { "False" }.to_string())),
        ],
    );
    if cache_file.is_file() {
        return raster::load_png(&cache_file);
    }

    let bg_color = "#323330";
    let mut text_color = "#FFFFFF".to_string();
    if let Some(c) = color.filter(|c| !c.is_empty())
        && crate::export::color::getrgb(c).is_ok()
    {
        text_color = c.to_string();
    }

    let (v_width, v_height) = (270.93332f64, 270.93332f64);
    let scale_size = 1000i64;
    let super_scale = 4f64;
    let (width, height) = (scale_size as f64 * super_scale, scale_size as f64 * super_scale);

    let sx = 0.26459082f64;
    let sy = 0.26490621f64;
    let tx = -13.684176f64;
    let ty = 24.697131f64;
    let final_scale_x = width / v_width;
    let final_scale_y = height / v_height;

    let bg = crate::export::color::getrgb(bg_color)?;
    let fg = crate::export::color::getrgb(&text_color)?;
    let mut img = image::RgbaImage::from_pixel(width as u32, height as u32, image::Rgba([bg[0], bg[1], bg[2], 255]));

    for path_d in SSH_PATHS {
        for poly in parse_svg_path(path_d) {
            let new_poly: Vec<(f32, f32)> = poly
                .into_iter()
                .map(|(px, py)| {
                    let ptx = (px * sx + tx) * final_scale_x;
                    let pty = (py * sy + ty) * final_scale_y;
                    (ptx as f32, pty as f32)
                })
                .collect();
            if !new_poly.is_empty() {
                raster::polygon(&mut img, &new_poly, [fg[0], fg[1], fg[2], 255]);
            }
        }
    }

    let img = raster::resize_lanczos(&img, scale_size as u32, scale_size as u32);
    let img = if reverse { raster::mirror(&img) } else { img };
    raster::save_png(&img, &cache_file)?;
    Ok(img)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn parse_basic_svg_path() {
        let polys = parse_svg_path("M 10 10 L 20 10 L 20 20 Z M 30 30 l 5 5 L 40 40");
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0], vec![(10.0, 10.0), (20.0, 10.0), (20.0, 20.0)]);
        // M(30,30) → l 5 5 → (35,35) → L 40 40
        assert_eq!(polys[1], vec![(30.0, 30.0), (35.0, 35.0), (40.0, 40.0)]);
    }

    #[test]
    fn parse_h_v_c_s() {
        let polys = parse_svg_path("M 0 0 h 10 v 10 H 5 c 1 1 2 2 3 3 s 1 1 2 2");
        assert_eq!(polys[0][1], (10.0, 0.0));
        assert_eq!(polys[0][2], (10.0, 10.0));
        assert_eq!(polys[0][3], (5.0, 10.0));
        // c 与 s 各产生 10 个中间点 + 终点
        assert_eq!(polys[0].len(), 4 + 10 + 10);
    }
}
