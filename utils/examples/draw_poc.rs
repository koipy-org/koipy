#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! DRAW-01 POC：验证 ab_glyph 能加载中文字体并栅格化中文 + twemoji PNG 贴图。
//! 运行：cargo run -p koipy-core --example draw_poc（在 workspace 根目录）。

use ab_glyph::{Font, FontRef, FontVec, ScaleFont};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let font_data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../resources/alibaba-Regular.otf"))?;
    let font_vec = FontVec::try_from_vec(font_data.clone())?;
    let font = FontRef::try_from_slice(&font_data)?;
    let sized = font.as_scaled(38.0);
    println!(
        "font loaded: {} glyphs, ascent={}, descent={}",
        font_vec.glyph_count(),
        sized.ascent(),
        sized.descent()
    );

    let text = "节点名称 类型 每秒速度 12.34ms ✅";
    let mut total_advance = 0.0f32;
    let mut glyph_count = 0;
    for ch in text.chars() {
        let gid = sized.glyph_id(ch);
        let adv = sized.h_advance(gid);
        total_advance += adv;
        glyph_count += 1;
        if ch == '中' {
            let glyph = sized.scaled_glyph(ch);
            let outlined = sized.outline_glyph(glyph).ok_or("no outline for 中")?;
            println!("'中' advance={adv:.2}, outline bounds={:?}", outlined.px_bounds());
        }
    }
    println!("text_width('{text}') ≈ {total_advance:.2}px over {glyph_count} chars");

    let (w, h) = (420u32, 120u32);
    let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([255u8, 255, 255, 255]));
    let baseline = 10.0 + sized.ascent();
    let mut pen_x = 10.0f32;
    for ch in "中文测速OK".chars() {
        let gid = sized.glyph_id(ch);
        let glyph = gid.with_scale_and_position(38.0, ab_glyph::point(pen_x, baseline));
        if let Some(outlined) = sized.outline_glyph(glyph) {
            outlined.draw(|x: u32, y: u32, c: f32| {
                if x < w && y < h {
                    let p = img.get_pixel_mut(x, y);
                    let cov = (c * 255.0) as u16;
                    p.0[0] = ((255 - cov) * u16::from(p.0[0]) / 255) as u8;
                    p.0[1] = ((255 - cov) * u16::from(p.0[1]) / 255) as u8;
                    p.0[2] = ((255 - cov) * u16::from(p.0[2]) / 255) as u8;
                }
            });
        }
        pen_x += sized.h_advance(gid);
    }

    let emoji_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../resources/emoji/twemoji/assets/72x72/1f9ec.png"
    );
    let emoji = image::open(emoji_path)?.to_rgba8();
    println!("emoji 🧬 size: {}x{}", emoji.dimensions().0, emoji.dimensions().1);
    let scaled = image::imageops::resize(&emoji, 38, 38, image::imageops::FilterType::CatmullRom);
    image::imageops::overlay(&mut img, &scaled, 300, 30);

    img.save(concat!(env!("CARGO_MANIFEST_DIR"), "/../target/poc_draw.png"))?;

    let non_white = img.pixels().filter(|p| p.0[..3] != [255, 255, 255]).count();
    println!("non-white pixels: {non_white} / {}", w * h);
    assert!(total_advance > 200.0, "text advance too small: {total_advance}");
    assert!(non_white > 500, "too few drawn pixels");
    let emoji_px = img.get_pixel(300 + 19, 30 + 19).0;
    println!("emoji center pixel: {emoji_px:?}");
    println!("POC OK");
    Ok(())
}
