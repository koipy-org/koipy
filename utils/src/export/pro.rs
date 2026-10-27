//! Pro 系列绘图：多后端嵌套列表结果。
//!
//! 对应 `export.py::KoiDrawPro`、`TopoInboundPro`、`TopoOutboundPro`、
//! `TopoDraw`、`TopoDrawPro`。布局公式逐字段对齐 Python。

use ab_glyph::ScaleFont;

use crate::export::color::getrgb;
use crate::export::config::{DrawConfig, ExportLang};
use crate::export::data::{CellValue, InfoTable};
use crate::export::font::{KoiFont, TextMeter};
use crate::export::helper::{atof, count_continuous_elements};
use crate::export::koi_draw::{KoiDraw, KoiVariant, bisect_right, style_map_of};
use crate::export::{Canvas, ColorResolver, TextOpts};
use crate::{Error, Result};

fn pick_representative(value: &CellValue, default: &str) -> String {
    value.pick_representative().unwrap_or_else(|| default.to_string())
}

fn pick_compare(value: &CellValue) -> String {
    value.pick_compare()
}

/// 速度块的数值解析（原版持有 float，这里从字符串解析）。
fn parse_speed(s: &str) -> Option<f64> {
    let v = atof(s);
    if v == 0.0 && !s.chars().any(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(v)
    }
}

/// Pro 变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProVariant {
    KoiPro,
    TopoInboundPro,
    TopoOutboundPro,
}

/// Pro 系列：持有底层 [`KoiDraw`] 并复用其布局/颜色/水印能力。
#[derive(Debug)]
pub struct ProDraw {
    pub inner: KoiDraw,
    pub slave_names: Vec<String>,
    pub slave_count: usize,
    pub variant: ProVariant,
}

impl std::ops::Deref for ProDraw {
    type Target = KoiDraw;
    fn deref(&self) -> &KoiDraw {
        &self.inner
    }
}

fn pro_koi_variant(variant: ProVariant) -> KoiVariant {
    match variant {
        ProVariant::KoiPro => KoiVariant::Koi,
        ProVariant::TopoInboundPro => KoiVariant::TopoInbound,
        ProVariant::TopoOutboundPro => KoiVariant::TopoOutbound,
    }
}

impl ProDraw {
    /// 对应 KoiDrawPro/TopoInboundPro/TopoOutboundPro 的 `__init__`。
    pub fn new(
        variant: ProVariant,
        primarykey: &str,
        allinfo: InfoTable,
        cfg: DrawConfig,
        lang: ExportLang,
        font: KoiFont,
        slave_names: Vec<String>,
    ) -> Result<Self> {
        Self::new_with_meter(variant, primarykey, allinfo, cfg, lang, font, slave_names, None)
    }

    /// 构造期即注入文本度量（对应 Python Recorder 语义）。
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_meter(
        variant: ProVariant,
        primarykey: &str,
        allinfo: InfoTable,
        cfg: DrawConfig,
        lang: ExportLang,
        font: KoiFont,
        slave_names: Vec<String>,
        meter: Option<Box<dyn TextMeter>>,
    ) -> Result<Self> {
        let slave_count = if slave_names.is_empty() { 1 } else { slave_names.len() };
        let mut inner = match meter {
            Some(m) => KoiDraw::new_with_meter(
                pro_koi_variant(variant),
                primarykey,
                allinfo,
                cfg,
                lang,
                font,
                m,
                Some(slave_count),
            )?,
            None => KoiDraw::new(pro_koi_variant(variant), primarykey, allinfo, cfg, lang, font)?,
        };
        inner.is_pro = true;
        inner.pro_slave_count = slave_count;
        inner.slave_names = slave_names.clone();

        // 注入后端名列
        let backend_key = inner.lang.Export_Backend.clone();
        let basedata_num = inner.cfg.basedata_num;
        let backend_data: Vec<CellValue> = (0..basedata_num)
            .map(|_| CellValue::Nested(slave_names.clone()))
            .collect();
        match variant {
            ProVariant::KoiPro => {
                let anchor = inner.lang.Export_NodeName.clone();
                inner.info.insert_after(&anchor, backend_key.clone(), backend_data);
            }
            _ => {
                let anchor = inner.primarykey.clone();
                inner.info.insert_after(&anchor, backend_key.clone(), backend_data);
            }
        }

        // 重新计算尺寸（对应子类重算 height/width）
        inner.height = inner.get_height();
        let (width, width_list) = inner.get_width(0);
        inner.width = width;
        inner.width_list = width_list;

        Ok(Self {
            inner,
            slave_names,
            slave_count,
            variant,
        })
    }

    pub fn backend_key(&self) -> String {
        self.inner.lang.Export_Backend.clone()
    }

    fn cell(&self, key: &str, t: usize) -> CellValue {
        self.inner
            .info
            .get(key)
            .and_then(|col| col.get(t))
            .cloned()
            .unwrap_or(CellValue::Scalar(String::new()))
    }

    fn as_list(&self, content: &CellValue) -> Vec<String> {
        match content {
            CellValue::Nested(items) if !items.is_empty() => items.clone(),
            CellValue::Nested(_) => Vec::new(),
            CellValue::Scalar(s) => vec![s.clone(); self.slave_count],
        }
    }

    fn draw_content(&self, img: &mut Canvas, x: i64, y: i64, content: &str) -> Result<()> {
        let fill = getrgb(&self.inner.color.font.value)?;
        let opts = TextOpts {
            emoji_source: Some(&self.inner.emoji_source),
            emoji_offset: (0, 6),
            invert_emoji: self.inner.cfg.image.invert,
            ..TextOpts::default()
        };
        img.draw_text(x, y, content, fill, &self.inner.font, &opts);
        Ok(())
    }

    fn draw_content_plain(&self, img: &mut Canvas, x: i64, y: i64, content: &str) -> Result<()> {
        let fill = getrgb(&self.inner.color.font.value)?;
        img.draw_str(x, y, content, fill, &self.inner.font, self.inner.font.scaled().ascent());
        Ok(())
    }

    /// 类型列绘制（`_draw_type`，Pro 路径 `_width_list[i2=-1]` → `col_width`）。
    fn draw_type(&self, img: &mut Canvas, width: i64, col_width: i64, y_idx: f64, content: &str) -> Result<()> {
        let inner = &self.inner;
        let ls = inner.cfg.linespace;
        let mut logosize = inner.cfg.logosize;
        let ctofs = inner.cfg.ctofs as i64 - 7;
        let display_text = content.to_string();
        let content_lower = content.to_lowercase();

        let bg_color = if inner.color.background.script.value.is_empty() {
            inner.color.background.speed.value.clone()
        } else {
            inner.color.background.script.value.clone()
        };
        let mut logo_img = None;
        if inner.cfg.image.logo
            && let Some((kind, size_mul)) = crate::logo::LogoKind::resolve(&content_lower)
        {
            if size_mul != 1.0 {
                logosize = (logosize as f64 * size_mul) as i64;
            }
            logo_img = kind
                .draw(
                    &inner.cfg.resources_dir,
                    Some(&bg_color),
                    content_lower == "shadowsocksr",
                )
                .ok();
        }

        let x = if let Some(logo) = logo_img.as_ref() {
            let logo = crate::logo::raster::resize_lanczos(logo, logosize as u32, logosize as u32);
            let paste_y = (y_idx * ls as f64 + (ls - logosize) as f64 / 2.0) as i64;
            let logo_x = inner.get_mid(width, width + col_width, &display_text);
            img.alpha_composite(&logo, logo_x - logosize / 2, paste_y);
            inner.get_mid(width + logosize + 10, width + col_width, &display_text)
        } else {
            inner.get_mid(width, width + col_width, &display_text)
        };
        self.draw_content(img, x, (ls as f64 * y_idx) as i64 + ctofs, &display_text)
    }

    // ---------------- merge 逻辑 ----------------

    /// 对应 `KoiDrawPro.merge_pos`。
    pub fn merge_pos(&self, value_list: &[CellValue], idx: usize) -> (f64, bool, bool) {
        let display: Vec<String> = value_list.iter().map(|c| c.display()).collect();
        let (left, right) = count_continuous_elements(&display, idx);
        if left == 0 && right == 0 {
            return (0.0, true, true);
        }
        let is_draw_line = right == 0;
        let mut offset_y = 0.0f64;
        let mut is_draw_text = false;
        if left == right {
            is_draw_text = true;
        } else if left + 1 == right {
            is_draw_text = true;
            offset_y = (self.inner.cfg.linespace * self.slave_count as i64) as f64 / 2.0;
        }
        (offset_y, is_draw_text, is_draw_line)
    }

    /// 对应 `merge_pos_pro`（Topo Pro 系列）。
    pub fn merge_pos_pro(&self, value_list: &[CellValue], idx: usize) -> (f64, bool, bool) {
        let compare: Vec<String> = value_list.iter().map(pick_compare).collect();
        let (left, right) = count_continuous_elements(&compare, idx);
        let total_nodes = left + right + 1;
        let mut is_draw_text = false;
        let mut offset_y = 0.0f64;
        if left == (total_nodes - 1) / 2 {
            is_draw_text = true;
            let ls = self.inner.cfg.linespace as f64;
            let sc = self.slave_count as f64;
            let center_y_rel = (-(left as f64) * sc * ls) + (total_nodes as f64 * sc * ls / 2.0);
            offset_y = center_y_rel - ls / 2.0;
        }
        (offset_y, is_draw_text, right == 0)
    }

    // ---------------- draw_line ----------------

    fn draw_line_pro(&self, img: &mut Canvas) -> Result<()> {
        match self.variant {
            ProVariant::KoiPro => self.draw_line_koi_pro(img),
            ProVariant::TopoInboundPro => self.draw_line_topo_pro(img, false),
            ProVariant::TopoOutboundPro => self.draw_line_topo_pro(img, true),
        }
    }

    fn draw_line_koi_pro(&self, img: &mut Canvas) -> Result<()> {
        let ls = self.inner.cfg.linespace;
        let width = self.inner.width;
        let height = self.inner.height;
        let xline = getrgb(&self.inner.cfg.xline_c)?;
        let yline = getrgb(&self.inner.cfg.yline_c)?;

        img.line(0, ls, width, ls, 2, xline);
        img.line(0, ls * 2, width, ls * 2, 2, xline);
        img.line(0, height - ls * 3, width, height - ls * 3, 2, xline);
        img.line(0, height - ls * 2, width, height - ls * 2, 2, xline);
        img.line(0, height - ls, width, height - ls, 2, xline);

        if self.inner.width_list.len() < 2 {
            return Ok(());
        }
        let mut start_x = self.inner.width_list[0] + self.inner.width_list[1];
        for w in self.inner.width_list.iter().skip(2) {
            img.line(
                start_x,
                ls + self.inner.cfg.ctofs as i64 - 7,
                start_x,
                height - ls * 3,
                2,
                yline,
            );
            start_x += *w;
        }
        Ok(())
    }

    fn draw_line_topo_pro(&self, img: &mut Canvas, outbound: bool) -> Result<()> {
        let ls = self.inner.cfg.linespace;
        let width = self.inner.width;
        let height = self.inner.height;
        let xline = getrgb(&self.inner.cfg.xline_c)?;
        let yline = getrgb(&self.inner.cfg.yline_c)?;

        img.line(0, ls, width, ls, 3, xline);
        img.line(0, ls * 2, width, ls * 2, 3, xline);
        img.line(0, height - ls, width, height - ls, 3, xline);

        let bottom = if outbound { height - ls * 2 } else { height - ls };
        let mut start_x = self.inner.width_list.first().copied().unwrap_or(0);
        for w in self.inner.width_list.iter().skip(1) {
            img.line(start_x, ls, start_x, bottom, 3, yline);
            start_x += *w;
        }
        Ok(())
    }

    fn draw_speed_block_pro(&self, img: &mut Canvas, start_x: i64, start_y: i64, speed_v_list: &[f64]) -> Result<()> {
        let inner = &self.inner;
        let mut resize = 1.0f64;
        if matches!(
            crate::config::model::speed_format_from_str(&inner.cfg.image.speedFormat),
            crate::config::model::SPEED_FORMAT_BIT_DECIMAL | crate::config::model::SPEED_FORMAT_BIT_BINARY
        ) {
            resize = 8.0;
        }
        let max_speed = speed_v_list.iter().cloned().fold(0.0f64, f64::max);
        let plain_speed = 50.0 * resize;
        let speed_interval: Vec<f64> = inner.color.speed.iter().map(|c| c.label).collect();
        let mut speedblock_x = start_x;
        for speed_v in speed_v_list {
            let mut ratio_height = if max_speed < plain_speed {
                (inner.cfg.linespace as f64 * speed_v / plain_speed) as i64
            } else {
                (inner.cfg.linespace as f64 * speed_v / max_speed) as i64
            };
            if ratio_height > inner.cfg.linespace {
                ratio_height = inner.cfg.linespace;
            }
            let speedblock_y = start_y + (inner.cfg.linespace - ratio_height);
            let j = bisect_right(&speed_interval, *speed_v).saturating_sub(1);
            let c = &inner.color.speed[j];
            let block = Canvas::c_block_grad(
                inner.cfg.speed_block_width,
                ratio_height,
                getrgb(&c.value)?,
                getrgb(&c.end_color)?,
                c.alpha.clamp(0, 255) as u8,
                inner.end_color_flag,
            );
            img.alpha_composite(&block, speedblock_x, speedblock_y);
            speedblock_x += inner.cfg.speed_block_width;
        }
        Ok(())
    }

    /// `KoiDrawPro.draw_block`。
    fn draw_block_koi_pro(&self, img: &mut Canvas, t: usize, key_list: &[String], width_list: &[i64]) -> Result<()> {
        let inner = &self.inner;
        let ls = inner.cfg.linespace;
        if key_list.len() < 3 {
            return Ok(());
        }
        let mut width = width_list[0] + width_list[1];
        let width_list = &width_list[2..];
        let key_list = &key_list[2..];
        let lang = &inner.lang;
        let style_map = style_map_of(&inner.allinfo);
        let base_y = ls * (t as i64 * self.slave_count as i64 + 2);

        for (i, key) in key_list.iter().enumerate() {
            let content = self.cell(key, t);
            let list = self.as_list(&content);
            for (s_idx, content) in list.iter().enumerate() {
                let current_y = base_y + s_idx as i64 * ls;
                if key == &lang.Export_SpeedPerSecond || key == &lang.Export_UpSpeedPerSecond {
                    let speeds: Vec<f64> = parse_speed(content).into_iter().collect();
                    self.draw_speed_block_pro(img, width, current_y, &speeds)?;
                } else {
                    let c = inner.hit_color(key, content);
                    let c = ColorResolver::resolve_background_color(&style_map, key, t, &c, Some(s_idx));
                    let block = Canvas::c_block_grad(
                        width_list[i],
                        ls,
                        getrgb(&c.value)?,
                        getrgb(&c.end_color)?,
                        c.alpha.clamp(0, 255) as u8,
                        inner.end_color_flag,
                    );
                    img.alpha_composite(&block, width, current_y);
                }
            }
            width += width_list[i];
        }
        Ok(())
    }

    // ---------------- 主渲染 ----------------

    pub fn render(&self) -> Result<Canvas> {
        match self.variant {
            ProVariant::KoiPro => self.render_koi_pro(),
            ProVariant::TopoInboundPro => self.render_topo_pro(false),
            ProVariant::TopoOutboundPro => self.render_topo_pro(true),
        }
    }

    /// 对应 `KoiDrawPro.draw`。
    pub fn render_koi_pro(&self) -> Result<Canvas> {
        let inner = &self.inner;
        let ls = inner.cfg.linespace;
        let ctofs = inner.cfg.ctofs as i64 - 7;
        let width_list = &inner.width_list;
        let key_list = inner.get_key_list();
        let backend_key = self.backend_key();

        let mut img = inner.draw_background_canvas()?;
        inner.draw_info(&mut img, None)?;
        inner.draw_label(&mut img)?;

        // 提前绘制颜色相关块，防止覆盖文字
        for t in 0..inner.cfg.basedata_num {
            self.draw_block_koi_pro(&mut img, t, &key_list, width_list)?;
        }

        let xline = getrgb(&inner.cfg.xline_c)?;
        for t in 0..inner.cfg.basedata_num {
            let base_y_idx = t as i64 * self.slave_count as i64 + 2;
            let idx_str = (t + 1).to_string();
            let x = inner.get_mid(0, width_list[0], &idx_str);
            let y = ls * base_y_idx + ctofs + (self.slave_count as i64 - 1) * ls / 2;
            self.draw_content_plain(&mut img, x, y, &idx_str)?;

            let line_y = ls * ((t as i64 + 1) * self.slave_count as i64 + 2);
            img.line(0, line_y, width_list[0], line_y, 2, xline);

            let node_name = inner.basedata[t].display();
            if inner.cfg.contain_geo() {
                let (ofs_y, is_draw_text, is_draw_line) = self.merge_pos(&inner.basedata, t);
                let geo_x = inner.get_mid(width_list[0] + 100, width_list[1], &node_name) + 20;
                if is_draw_text {
                    self.draw_content(&mut img, geo_x, ls * base_y_idx + ctofs + ofs_y as i64, &node_name)?;
                }
                if is_draw_line {
                    img.line(width_list[0], line_y, width_list[0] + width_list[1], line_y, 2, xline);
                }
            } else {
                let y = ls * base_y_idx + ctofs + (self.slave_count as i64 - 1) * ls / 2;
                self.draw_content(&mut img, width_list[0] + 10, y, &node_name)?;
                img.line(width_list[0], line_y, width_list[0] + width_list[1], line_y, 2, xline);
            }

            let mut width = width_list[0] + width_list[1];
            for (i, t2) in key_list.iter().enumerate().skip(2) {
                let i2 = i;
                if t2 == &inner.lang.Export_SpeedPerSecond || t2 == &inner.lang.Export_UpSpeedPerSecond {
                    width += width_list[i2];
                    continue;
                }

                let content = self.cell(t2, t);

                if t2 == &backend_key {
                    let list = self.as_list(&content);
                    for (s_idx, alias) in list.iter().enumerate() {
                        let current_y = ls * (base_y_idx + s_idx as i64);
                        let x = inner.get_mid(width, width + width_list[i2], alias);
                        self.draw_content(&mut img, x, current_y + ctofs, alias)?;
                        let ly = ls * (base_y_idx + s_idx as i64 + 1);
                        img.line(width, ly, width + width_list[i2], ly, 2, xline);
                    }
                    width += width_list[i2];
                    continue;
                }

                // should_merge 在原版恒为 False（死分支），不复刻
                let list = self.as_list(&content);
                for (s_idx, ct) in list.iter().enumerate() {
                    let current_y = ls * (base_y_idx + s_idx as i64);
                    if t2 == &inner.lang.Export_Type {
                        self.draw_type(&mut img, width, width_list[i2], (base_y_idx + s_idx as i64) as f64, ct)?;
                    } else {
                        let x = inner.get_mid(width, width + width_list[i2], ct);
                        self.draw_content(&mut img, x, current_y + ctofs, ct)?;
                    }
                    let ly = ls * (base_y_idx + s_idx as i64 + 1);
                    img.line(width, ly, width + width_list[i2], ly, 2, xline);
                }
                width += width_list[i2];
            }
        }

        self.draw_line_pro(&mut img)?;
        inner.draw_watermark(&mut img)?;
        Ok(img)
    }

    /// 对应 `TopoInboundPro.draw`（outbound=false）/ `TopoOutboundPro.draw`（outbound=true）。
    pub fn render_topo_pro(&self, outbound: bool) -> Result<Canvas> {
        let inner = &self.inner;
        let ls = inner.cfg.linespace;
        let ctofs = inner.cfg.ctofs as i64 - 7;
        let width_list = &inner.width_list;
        let key_list = inner.get_key_list();
        let lang = &inner.lang;
        let backend_key = self.backend_key();

        let stack4 = inner.load_stack_image("4.png")?;
        let stack6 = inner.load_stack_image("6.png")?;
        let stack_no = inner.load_stack_image("no.png")?;

        let mut img = inner.draw_background_canvas()?;
        let title = if outbound { Some("出口分析") } else { None };
        inner.draw_info(&mut img, title)?;
        inner.draw_label(&mut img)?;

        let xline = getrgb(&inner.cfg.xline_c)?;

        for t in 0..inner.cfg.basedata_num {
            let base_y_idx = t as i64 * self.slave_count as i64 + 2;

            // --- 序号列（合并居中） ---
            let idx_str = (t + 1).to_string();
            let center_y_abs = ls * base_y_idx + (self.slave_count as i64 * ls / 2);
            let x = inner.get_mid(0, width_list[0], &idx_str);
            self.draw_content_plain(&mut img, x, center_y_abs - ls / 2 + ctofs, &idx_str)?;

            let node_bottom_y = ls * ((t as i64 + 1) * self.slave_count as i64 + 2);
            img.line(0, node_bottom_y, width_list[0], node_bottom_y, 3, xline);

            // --- 主键列（合并） ---
            let basedata_val = inner.basedata[t].clone();
            let (ofs_y, is_draw_text, is_draw_line) = self.merge_pos_pro(&inner.basedata, t);
            let display_val = pick_representative(&basedata_val, "-");
            let anchor = if outbound { 140 } else { 135 };
            let geo_x = inner.get_mid(width_list[0] + anchor, width_list[1], &display_val);
            if is_draw_text {
                self.draw_content(&mut img, geo_x, ls * base_y_idx + ctofs + ofs_y as i64, &display_val)?;
            }
            if is_draw_line {
                img.line(
                    width_list[0],
                    node_bottom_y,
                    width_list[0] + width_list[1],
                    node_bottom_y,
                    3,
                    xline,
                );
            }

            // --- 其它列 ---
            let mut width = width_list[0] + width_list[1];
            for (i, col_key) in key_list.iter().enumerate().skip(2) {
                let i2 = i;
                let col_width = width_list[i2];
                let content = self.cell(col_key, t);

                // 栈列
                if col_key == &lang.Export_Stack && inner.emoji_enable {
                    let list = self.as_list(&content);
                    let is_node_consistent = if matches!(&content, CellValue::Nested(items) if items.is_empty()) {
                        false
                    } else {
                        list.iter().all(|x| x == &list[0])
                    };

                    if is_node_consistent {
                        let val = list[0].clone();
                        let block_center_y = (ls * base_y_idx) as f64 + (self.slave_count as f64 * ls as f64 / 2.0);
                        if val == "46" {
                            let py = (block_center_y - 25.0 / 2.0) as i64;
                            img.paste(&stack4, width + (col_width - 40) / 2 - 10, py);
                            img.paste(&stack6, width + (col_width - 40) / 2 + 20, py);
                        } else {
                            let s_img = match val.as_str() {
                                "4" => &stack4,
                                "6" => &stack6,
                                _ => &stack_no,
                            };
                            let px = width + (col_width - 25) / 2;
                            let py = (block_center_y - 25.0 / 2.0) as i64;
                            img.paste(s_img, px, py);
                        }
                    } else {
                        for (s_idx, val) in list.iter().enumerate() {
                            let cy = ls * (base_y_idx + s_idx as i64);
                            if val == "46" {
                                continue;
                            }
                            let s_img = match val.as_str() {
                                "4" => &stack4,
                                "6" => &stack6,
                                _ => &stack_no,
                            };
                            img.paste(s_img, width + (col_width - 25) / 2, cy + (ls - 25) / 2);
                        }
                    }
                    img.line(width, node_bottom_y, width + col_width, node_bottom_y, 3, xline);
                    width += col_width;
                    continue;
                }

                // 簇列：OutboundPro 走合并计数；InboundPro 逐后端绘制
                if col_key == &lang.Export_Cluster {
                    if !outbound {
                        let list = self.as_list(&content);
                        for (s_idx, val) in list.iter().enumerate() {
                            let cy = ls * (base_y_idx + s_idx as i64);
                            let cx = inner.get_mid(width, width + col_width, val);
                            self.draw_content(&mut img, cx, cy + ctofs, val)?;
                            img.line(width, cy + ls, width + col_width, cy + ls, 3, xline);
                        }
                    } else {
                        let (ofs_y, is_draw_text, is_draw_line) =
                            self.merge_pos_pro(inner.info.get(col_key).map(Vec::as_slice).unwrap_or(&[]), t);
                        if is_draw_text {
                            let raw: Vec<String> = inner
                                .info
                                .get(col_key)
                                .map(|c| c.iter().map(pick_compare).collect())
                                .unwrap_or_default();
                            let (left, right) = count_continuous_elements(&raw, t);
                            let count_val = (left + right + 1).to_string();
                            let cx = inner.get_mid(width, width + col_width, &count_val);
                            self.draw_content(&mut img, cx, ls * base_y_idx + ctofs + ofs_y as i64, &count_val)?;
                        }
                        if is_draw_line {
                            img.line(width, node_bottom_y, width + col_width, node_bottom_y, 3, xline);
                        }
                    }
                    width += col_width;
                    continue;
                }

                let is_backend_col = col_key == &backend_key;
                let is_metric = ["Delay", "RTT", "Speed", "速度", "延迟", "HTTP"]
                    .iter()
                    .any(|x| col_key.contains(x));

                let has_slaves_same = match &content {
                    CellValue::Nested(items) if !items.is_empty() => {
                        let normalized: Vec<String> = items
                            .iter()
                            .map(|v| pick_compare(&CellValue::Scalar(v.clone())))
                            .collect();
                        normalized.iter().all(|x| x == &normalized[0])
                    }
                    CellValue::Nested(_) => false,
                    CellValue::Scalar(_) => true,
                };

                let should_merge =
                    !is_backend_col && !is_metric && (outbound || col_key != &lang.Export_Cluster) && has_slaves_same;

                if is_backend_col {
                    let list = self.as_list(&content);
                    for (s_idx, val) in list.iter().enumerate() {
                        let cy = ls * (base_y_idx + s_idx as i64);
                        let cx = inner.get_mid(width, width + col_width, val);
                        self.draw_content(&mut img, cx, cy + ctofs, val)?;
                        img.line(width, cy + ls, width + col_width, cy + ls, 3, xline);
                    }
                } else if should_merge {
                    let merged_val = pick_representative(&content, "-");
                    let (ofs_y, is_draw_text, is_draw_line) =
                        self.merge_pos_pro(inner.info.get(col_key).map(Vec::as_slice).unwrap_or(&[]), t);
                    if is_draw_text {
                        if col_key == &lang.Export_Type {
                            let y_idx = base_y_idx as f64 + ofs_y / ls as f64;
                            self.draw_type(&mut img, width, col_width, y_idx, &merged_val)?;
                        } else {
                            let cx = inner.get_mid(width, width + col_width, &merged_val);
                            self.draw_content(&mut img, cx, ls * base_y_idx + ctofs + ofs_y as i64, &merged_val)?;
                        }
                    }
                    if is_draw_line {
                        img.line(width, node_bottom_y, width + col_width, node_bottom_y, 3, xline);
                    }
                } else {
                    let list = self.as_list(&content);
                    for (s_idx, val) in list.iter().enumerate() {
                        let cy = ls * (base_y_idx + s_idx as i64);
                        if col_key == &lang.Export_Type {
                            self.draw_type(&mut img, width, col_width, (base_y_idx + s_idx as i64) as f64, val)?;
                        } else {
                            let cx = inner.get_mid(width, width + col_width, val);
                            self.draw_content(&mut img, cx, cy + ctofs, val)?;
                        }
                        img.line(width, cy + ls, width + col_width, cy + ls, 3, xline);
                    }
                }
                width += col_width;
            }
        }

        self.draw_line_pro(&mut img)?;
        inner.draw_watermark(&mut img)?;
        Ok(img)
    }
}

// ---------------- TopoDraw / TopoDrawPro ----------------

fn rebuild_koi(
    variant: KoiVariant,
    key: &str,
    data: &InfoTable,
    mut cfg: DrawConfig,
    lang: &ExportLang,
    font: &KoiFont,
    compensation: i64,
) -> Result<KoiDraw> {
    cfg.last_index_compensation = compensation;
    KoiDraw::new(variant, key, data.clone(), cfg, lang.clone(), font_from(font)?)
}

fn rebuild_pro(
    variant: ProVariant,
    key: &str,
    data: &InfoTable,
    mut cfg: DrawConfig,
    lang: &ExportLang,
    font: &KoiFont,
    slave_names: Vec<String>,
    compensation: i64,
) -> Result<ProDraw> {
    cfg.last_index_compensation = compensation;
    ProDraw::new(
        variant,
        key,
        data.clone(),
        cfg,
        lang.clone(),
        font_from(font)?,
        slave_names,
    )
}

fn font_from(font: &KoiFont) -> Result<KoiFont> {
    KoiFont::from_bytes(font.raw_bytes().to_vec(), font.size())
}

fn compose_images(img1: Canvas, img2: Canvas, linespace: i64) -> Result<(Canvas, (u32, u32))> {
    let (w1, h1) = img1.size();
    let (w2, _h2) = img2.size();
    let out_w = w1.max(w2);
    let out_h = h1 + _h2 - linespace as u32 * 2;
    let mut out = Canvas::new(out_w, out_h.max(1), [255, 255, 255, 255]);
    out.paste(&img1.into_image(), 0, 0);
    out.paste(&img2.into_image(), 0, h1 as i64 - linespace * 2);
    Ok((out, (out_w, out_h.max(1))))
}

/// 对应 `TopoDraw`：普通双图拼接。
#[derive(Debug)]
pub struct TopoDraw;

impl TopoDraw {
    pub fn render(
        config: &DrawConfig,
        lang: &ExportLang,
        font: &KoiFont,
        inbound: &InfoTable,
        outbound: &InfoTable,
    ) -> Result<(Canvas, (u32, u32))> {
        let mut cfg1 = config.clone();
        let mut cfg2 = config.clone();
        cfg1.no_footer = true;
        cfg2.no_footer = false;
        cfg1.basedata_num = 0;
        cfg2.basedata_num = 0;

        let mut topo_in = KoiDraw::new(
            KoiVariant::TopoInbound,
            &lang.Export_Region,
            inbound.clone(),
            cfg1.clone(),
            lang.clone(),
            font_from(font)?,
        )?;
        let mut topo_out = KoiDraw::new(
            KoiVariant::TopoOutbound,
            &lang.Export_Entrance,
            outbound.clone(),
            cfg2.clone(),
            lang.clone(),
            font_from(font)?,
        )?;
        if topo_in.width < topo_out.width {
            topo_in = rebuild_koi(
                KoiVariant::TopoInbound,
                &lang.Export_Region,
                inbound,
                cfg1,
                lang,
                font,
                topo_out.width - topo_in.width,
            )?;
        } else {
            topo_out = rebuild_koi(
                KoiVariant::TopoOutbound,
                &lang.Export_Entrance,
                outbound,
                cfg2,
                lang,
                font,
                topo_in.width - topo_out.width,
            )?;
        }

        let img1 = topo_in.render()?;
        let img2 = topo_out.render()?;
        compose_images(img1, img2, config.linespace)
    }
}

/// 对应 `TopoDrawPro`：多后端双图拼接（flat 数据走普通 Topo，嵌套走 Pro）。
#[derive(Debug)]
pub struct TopoDrawPro;

impl TopoDrawPro {
    pub fn render(
        config: &DrawConfig,
        lang: &ExportLang,
        font: &KoiFont,
        inbound: &InfoTable,
        outbound: &InfoTable,
        slave_names: Vec<String>,
    ) -> Result<(Canvas, (u32, u32))> {
        let mut cfg1 = config.clone();
        let mut cfg2 = config.clone();
        cfg1.no_footer = true;
        cfg2.no_footer = false;
        cfg1.basedata_num = 0;
        cfg2.basedata_num = 0;

        let is_flat = topo_multi_flat(inbound) || topo_multi_flat(outbound);

        let (key_in, key_out) = if is_flat {
            let key_in = if inbound.get(&lang.Export_Entrance).is_some() {
                lang.Export_Entrance.clone()
            } else {
                lang.Export_Region.clone()
            };
            (key_in, lang.Export_Entrance.clone())
        } else {
            (lang.Export_Region.clone(), lang.Export_Entrance.clone())
        };

        if inbound.is_empty() {
            return Err(Error::draw("No inbound data provided."));
        }

        let (img1, img2) = if is_flat {
            let mut topo_in = KoiDraw::new(
                KoiVariant::TopoInbound,
                &key_in,
                inbound.clone(),
                cfg1.clone(),
                lang.clone(),
                font_from(font)?,
            )?;
            let mut topo_out = KoiDraw::new(
                KoiVariant::TopoOutbound,
                &key_out,
                outbound.clone(),
                cfg2.clone(),
                lang.clone(),
                font_from(font)?,
            )?;
            if topo_in.width < topo_out.width {
                topo_in = rebuild_koi(
                    KoiVariant::TopoInbound,
                    &key_in,
                    inbound,
                    cfg1,
                    lang,
                    font,
                    topo_out.width - topo_in.width,
                )?;
            } else {
                topo_out = rebuild_koi(
                    KoiVariant::TopoOutbound,
                    &key_out,
                    outbound,
                    cfg2,
                    lang,
                    font,
                    topo_in.width - topo_out.width,
                )?;
            }
            (topo_in.render()?, topo_out.render()?)
        } else {
            let mut topo_in = ProDraw::new(
                ProVariant::TopoInboundPro,
                &key_in,
                inbound.clone(),
                cfg1.clone(),
                lang.clone(),
                font_from(font)?,
                slave_names.clone(),
            )?;
            let mut topo_out = ProDraw::new(
                ProVariant::TopoOutboundPro,
                &key_out,
                outbound.clone(),
                cfg2.clone(),
                lang.clone(),
                font_from(font)?,
                slave_names.clone(),
            )?;
            if topo_in.width < topo_out.width {
                topo_in = rebuild_pro(
                    ProVariant::TopoInboundPro,
                    &key_in,
                    inbound,
                    cfg1,
                    lang,
                    font,
                    slave_names,
                    topo_out.width - topo_in.width,
                )?;
            } else {
                topo_out = rebuild_pro(
                    ProVariant::TopoOutboundPro,
                    &key_out,
                    outbound,
                    cfg2,
                    lang,
                    font,
                    slave_names,
                    topo_in.width - topo_out.width,
                )?;
            }
            (topo_in.render()?, topo_out.render()?)
        };

        compose_images(img1, img2, config.linespace)
    }
}

/// 对应 `_topo_multi_flat`：`allinfo["_topo_multi_flat"]` 的真值判定。
fn topo_multi_flat(t: &InfoTable) -> bool {
    t.get("_topo_multi_flat")
        .and_then(|col| col.first())
        .map(|cell| match cell {
            CellValue::Scalar(s) => !s.is_empty() && s != "False" && s != "false" && s != "0",
            CellValue::Nested(items) => !items.is_empty(),
        })
        .unwrap_or(false)
}
