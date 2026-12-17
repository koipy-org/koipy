//! Measures text and emoji independently for each report line.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use ab_glyph::ScaleFont;
use image::RgbaImage;

use super::canvas::{Canvas, TextOpts, frame_color, image_asset, resized_asset};
use super::emoji::{EmojiSource, to_nodes};
use super::font::{KoiFont, TextMeter};

#[derive(Clone, Copy, Default)]
struct Bounds {
    top: i64,
    bottom: i64,
}

impl Bounds {
    fn include(&mut self, other: Self) {
        if self.top == self.bottom {
            *self = other;
        } else if other.top < other.bottom {
            self.top = self.top.min(other.top);
            self.bottom = self.bottom.max(other.bottom);
        }
    }

    fn height(self) -> i64 {
        self.bottom - self.top
    }

    fn origin(self, center: i64) -> i64 {
        center - self.top - self.height() / 2
    }
}

#[derive(Clone)]
struct Sprite {
    bitmap: Arc<RgbaImage>,
    bounds: Bounds,
}

impl Sprite {
    fn load(source: &EmojiSource, text: &str, width: u32) -> Option<Self> {
        let asset = image_asset(&source.get_file_path(text)?)?;
        let height = (asset.original.height() as f32 / asset.original.width().max(1) as f32 * width as f32).ceil();
        let bitmap = resized_asset(&asset, width, height as u32);
        let mut rows = bitmap
            .rows()
            .enumerate()
            .filter_map(|(y, mut row)| row.any(|px| px[3] != 0).then_some(y as i64));
        let top = rows.next()?;
        let bottom = rows.next_back().unwrap_or(top) + 1;
        Some(Self {
            bitmap,
            bounds: Bounds { top, bottom },
        })
    }
}

enum Run<'a> {
    Text(Cow<'a, str>),
    Emoji(Sprite),
    Fallback(String, Bounds),
}

#[derive(Default)]
struct Line<'a> {
    runs: Vec<Run<'a>>,
    text: Bounds,
    height: i64,
}

/// Caches glyph and sprite measurements for one report font and emoji provider.
#[derive(Default)]
pub(super) struct TextMetrics {
    glyphs: HashMap<char, Bounds>,
    sprites: HashMap<String, Option<Sprite>>,
}

impl TextMetrics {
    fn bounds(&mut self, font: &KoiFont, text: &str) -> Bounds {
        let scaled = font.scaled();
        let mut bounds = Bounds::default();
        for ch in text.chars() {
            let glyph = self.glyphs.entry(ch).or_insert_with(|| {
                scaled
                    .outline_glyph(scaled.scaled_glyph(ch))
                    .map_or_else(Bounds::default, |outline| {
                        let rect = outline.px_bounds();
                        Bounds {
                            top: rect.min.y as i64,
                            bottom: rect.max.y as i64,
                        }
                    })
            });
            bounds.include(*glyph);
        }
        bounds
    }

    fn lines<'a>(&mut self, text: &'a str, font: &KoiFont, opts: &TextOpts) -> Vec<Line<'a>> {
        if text.is_ascii() && !text.contains('\n') {
            let text = text.strip_suffix('\r').unwrap_or(text);
            let bounds = self.bounds(font, text);
            return vec![Line {
                runs: vec![Run::Text(Cow::Borrowed(text))],
                text: bounds,
                height: bounds.height(),
            }];
        }
        to_nodes(text)
            .into_iter()
            .map(|nodes| {
                let mut line = Line::default();
                for node in nodes {
                    if node.is_emoji {
                        let sprite = self.sprites.entry(node.content.clone()).or_insert_with(|| {
                            Sprite::load(opts.emoji_source?, &node.content, font.size().max(1) as u32)
                        });
                        if let Some(sprite) = sprite {
                            line.height = line.height.max(sprite.bounds.height());
                            line.runs.push(Run::Emoji(sprite.clone()));
                        } else {
                            let bounds = self.bounds(font, &node.content);
                            line.height = line.height.max(bounds.height());
                            line.runs.push(Run::Fallback(node.content, bounds));
                        }
                    } else {
                        line.text.include(self.bounds(font, &node.content));
                        line.runs.push(Run::Text(Cow::Owned(node.content)));
                    }
                }
                line.height = line.height.max(line.text.height());
                if line.height == 0 {
                    line.height = font.size();
                }
                line
            })
            .collect()
    }

    pub(super) fn height(&mut self, text: &str, font: &KoiFont, opts: &TextOpts) -> i64 {
        if text.is_ascii() && !text.contains('\n') {
            return self.bounds(font, text).height();
        }
        block_height(&self.lines(text, font, opts), opts.spacing)
    }
}

fn block_height(lines: &[Line<'_>], spacing: i64) -> i64 {
    lines.iter().map(|l| l.height).sum::<i64>() + lines.len().saturating_sub(1) as i64 * spacing
}

impl Canvas {
    /// Draws text using the top-left origin of the first line.
    pub fn draw_text(&mut self, x: i64, y: i64, text: &str, fill: [u8; 3], font: &KoiFont, opts: &TextOpts) {
        let lines = TextMetrics::default().lines(text, font, opts);
        self.paint_lines((x, y), lines, fill, font, opts, false);
    }

    pub(super) fn draw_centered(
        &mut self,
        origin: (i64, i64),
        text: &str,
        fill: [u8; 3],
        font: &KoiFont,
        opts: &TextOpts,
        metrics: &mut TextMetrics,
    ) {
        if opts.frame_index < 0 && text.is_ascii() && !text.contains('\n') {
            let text = text.strip_suffix('\r').unwrap_or(text);
            let baseline = metrics.bounds(font, text).origin(origin.1) + opts.font_offset_y;
            self.draw_str(origin.0, baseline, text, fill, font, 0.0);
            return;
        }
        let lines = metrics.lines(text, font, opts);
        let top = origin.1 - block_height(&lines, opts.spacing) / 2;
        self.paint_lines((origin.0, top), lines, fill, font, opts, true);
    }

    fn paint_lines(
        &mut self,
        (x, mut top): (i64, i64),
        lines: Vec<Line<'_>>,
        fill: [u8; 3],
        font: &KoiFont,
        opts: &TextOpts,
        centered: bool,
    ) {
        let scaled = font.scaled();
        let ascent = if centered { 0.0 } else { scaled.ascent() };
        for line in lines {
            let mut pen = x;
            let center = top + line.height / 2;
            let y = if centered { line.text.origin(center) } else { top } + opts.font_offset_y;
            let emoji_y = |bounds: Bounds| (if centered { bounds.origin(center) } else { top }) + opts.emoji_offset.1;
            for run in line.runs {
                match run {
                    Run::Text(text) if opts.frame_index >= 0 => {
                        for (idx, ch) in text.chars().enumerate() {
                            let rgb = frame_color(opts.frame_index, idx);
                            self.draw_str(pen, y, ch.encode_utf8(&mut [0; 4]), rgb, font, ascent);
                            pen += scaled.h_advance(scaled.glyph_id(ch)) as i64;
                        }
                    }
                    Run::Text(text) => {
                        self.draw_str(pen, y, &text, fill, font, ascent);
                        pen += font.text_width(&text);
                    }
                    Run::Fallback(text, bounds) => {
                        self.draw_str(pen, emoji_y(bounds), &text, fill, font, ascent);
                        pen += font.text_width(&text);
                    }
                    Run::Emoji(sprite) => {
                        let left = pen + opts.emoji_offset.0;
                        let y = emoji_y(sprite.bounds);
                        if opts.invert_emoji {
                            let mut inverted = sprite.bitmap.as_ref().clone();
                            for pixel in inverted.pixels_mut() {
                                for channel in &mut pixel.0[..3] {
                                    *channel = 255 - *channel;
                                }
                            }
                            self.paste_masked(&inverted, left, y);
                        } else {
                            self.paste_masked(&sprite.bitmap, left, y);
                        }
                        pen += i64::from(sprite.bitmap.width());
                    }
                }
            }
            top += opts.spacing + if centered { line.height } else { font.size() };
        }
    }
}
