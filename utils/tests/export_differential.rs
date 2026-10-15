#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! DRAW-01/02 差分测试：以 Python oracle（`tests/oracle/draw_oracle.py`）生成的
//! 基线（`tests/../../tests/fixtures/draw_baseline.json`）逐值比对布局计算。
//!
//! 文本宽度用基线里的 PIL 度量表（`meter`）注入，从而让 Rust 侧复现与
//! PIL 完全相同的布局公式结果；字体栅格本身不在本测试范围内。

use std::collections::HashMap;
use std::sync::OnceLock;

use koipy_core::config::model::{Color, ColorCfg, MiaoSpeedSlave};
use koipy_core::export::helper::{atof, count_continuous_elements};
use koipy_core::export::{
    CellValue, ColorResolver, DrawConfig, ExportLang, InfoTable, KoiDraw, KoiFont, KoiVariant, ProDraw, ProVariant,
    TextMeter,
};
use serde_json::Value;

const FONT: &[u8] = include_bytes!("../../resources/alibaba-Regular.otf");

fn baseline() -> &'static Value {
    static BASELINE: OnceLock<Value> = OnceLock::new();
    BASELINE.get_or_init(|| {
        serde_json::from_str(include_str!("../../tests/fixtures/draw_baseline.json")).expect("baseline json")
    })
}

struct RecordedMeter {
    widths: HashMap<String, i64>,
}

impl RecordedMeter {
    fn from_baseline() -> Self {
        let mut widths = HashMap::new();
        for (k, w) in baseline()["meter"].as_object().expect("meter object") {
            widths.insert(k.clone(), w.as_i64().expect("meter int"));
        }
        Self { widths }
    }
}

impl TextMeter for RecordedMeter {
    fn text_width(&self, text: &str) -> i64 {
        *self
            .widths
            .get(text)
            .unwrap_or_else(|| panic!("meter 缺少字符串宽度记录: {text:?}"))
    }

    fn font_size(&self) -> i64 {
        38
    }
}

fn cell_from_json(v: &Value) -> CellValue {
    match v["t"].as_str().unwrap_or("s") {
        "n" => CellValue::Nested(
            v["v"]
                .as_array()
                .expect("nested list")
                .iter()
                .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))
                .collect(),
        ),
        _ => CellValue::Scalar(v["v"].as_str().unwrap_or_default().to_string()),
    }
}

fn table_from_json(v: &Value) -> InfoTable {
    let mut t = InfoTable::new();
    for (k, col) in v.as_object().expect("info object") {
        t.insert(
            k.clone(),
            col.as_array().expect("column").iter().map(cell_from_json).collect(),
        );
    }
    t
}

fn test_color_cfg() -> ColorCfg {
    let mk = |label: f64, name: &str, value: &str| Color {
        label,
        name: name.to_string(),
        value: value.to_string(),
        alpha: 255,
        end_color: "#ffffff".to_string(),
    };
    ColorCfg {
        delay: vec![
            mk(0.0, "d1", "#8d8b8e"),
            mk(50.0, "d3", "#e4f8f9"),
            mk(500.0, "d7", "#67c2cf"),
        ],
        speed: vec![
            mk(0.0, "s1", "#fae0e4"),
            mk(10.0, "s3", "#f9bec7"),
            mk(100.0, "s7", "#ff477e"),
        ],
        outColor: vec![mk(0.0, "o1", "#111111")],
        ..ColorCfg::default()
    }
}

fn test_cfg() -> DrawConfig {
    let mut cfg = DrawConfig::default();
    cfg.filter.include = "香港|日本".into();
    cfg.filter.exclude = "过期".into();
    cfg.timeused = "12.3".into();
    cfg.trafficused = 1024.0 * 1024.0 * 37.0;
    cfg.sort = "默认".into();
    cfg.slave_version = "4.7.2".into();
    cfg.thread_num = "4".into();
    cfg.image.color = Some(test_color_cfg());
    cfg.app_version = "2.1.1-dev-oracle".into();
    cfg.clock_emoji_override = Some("🕐".into());
    cfg.tz_override = Some("TZMASK".into());
    cfg.slavereq.task_name = "差分任务".into();
    cfg.slavereq.task_site = "example.com".into();
    cfg.slavereq.task_creator = Some(424242);
    cfg.slavereq.task_create_time = 1760000000.0;
    cfg.slavereq.slave = Some(MiaoSpeedSlave {
        comment: "本地后端".into(),
        ..MiaoSpeedSlave::default()
    });
    cfg
}

fn make_koi(variant: KoiVariant, primarykey: &str, table: InfoTable, cfg: DrawConfig) -> KoiDraw {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let meter = Box::new(RecordedMeter::from_baseline());
    KoiDraw::new_with_meter(
        variant,
        primarykey,
        table,
        cfg,
        ExportLang::default(),
        font,
        meter,
        None,
    )
    .unwrap()
}

fn make_pro(variant: ProVariant, primarykey: &str, table: InfoTable, cfg: DrawConfig) -> ProDraw {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let names: Vec<String> = baseline()["input"]["pro_slave_names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let meter = Some(Box::new(RecordedMeter::from_baseline()) as Box<dyn TextMeter>);
    ProDraw::new_with_meter(
        variant,
        primarykey,
        table,
        cfg,
        ExportLang::default(),
        font,
        names,
        meter,
    )
    .unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect()
}

// ---------------- 纯函数差分 ----------------

#[test]
fn differential_atof() {
    for case in baseline()["atof"].as_array().unwrap() {
        let input = case[0].as_str().unwrap();
        let expected = case[1].as_f64().unwrap();
        assert_eq!(atof(input), expected, "atof({input:?})");
    }
}

#[test]
fn differential_count_continuous() {
    let groups: HashMap<&str, Vec<String>> = HashMap::from([
        ("same", vec!["x".into(), "x".into(), "x".into()]),
        ("mixed", vec!["x".into(), "y".into(), "x".into(), "x".into()]),
        ("single", vec!["x".into()]),
        ("tail", vec!["y".into(), "x".into(), "x".into()]),
        ("head", vec!["x".into(), "x".into(), "y".into()]),
    ]);
    for case in baseline()["count_continuous"].as_array().unwrap() {
        let name = case[0].as_str().unwrap();
        let idx = case[1].as_u64().unwrap() as usize;
        let list = &groups[name];
        assert_eq!(
            count_continuous_elements(list, idx),
            (case[2].as_u64().unwrap() as usize, case[3].as_u64().unwrap() as usize),
            "{name}[{idx}]"
        );
    }
}

#[test]
fn differential_pick_representative() {
    for case in baseline()["pick_representative"].as_array().unwrap() {
        let cell = cell_from_json(&case[1]);
        let got = cell.pick_representative();
        match case[0].as_str().unwrap() {
            "x" => assert_eq!(got.as_deref(), Some("x")),
            "skip-placeholders" => assert_eq!(got.as_deref(), Some("3.2ms")),
            "all-placeholder" => assert_eq!(got.as_deref(), Some("N/A")),
            "empty" => assert_eq!(got, None),
            // Python `_pick_representative_value(["",""])` 落到 default（由调用方提供），
            // Rust 约定 None = 整格占位、调用方补 default，语义等价。
            "none-list" => assert_eq!(got, None),
            other => panic!("未知用例 {other}"),
        }
    }
}

#[test]
fn differential_normalize_color() {
    for case in baseline()["normalize_color"].as_array().unwrap() {
        let raw = case[0].as_str().unwrap();
        assert_eq!(
            ColorResolver::normalize_color(raw).as_deref(),
            case[1].as_str(),
            "normalize_color({raw:?})"
        );
    }
}

#[test]
fn differential_unlock_stats() {
    let expected = &baseline()["unlock_stats"];
    let mut table = InfoTable::new();
    table.insert(
        "奈飞",
        baseline()["unlock_stats_input"]
            .as_array()
            .unwrap()
            .iter()
            .map(cell_from_json)
            .collect(),
    );
    let got = koipy_core::export::unlock_stats(&table);
    assert_eq!(got.len(), 1);
    let (k, pairs) = &got[0];
    assert_eq!(k, "奈飞");
    let exp = &expected["奈飞"];
    assert_eq!(pairs.len(), exp.as_object().unwrap().len(), "键数");
    for (k0, n) in pairs {
        assert_eq!(*n, exp[k0.as_str()].as_i64().unwrap(), "unlock_stats[{k0}]");
    }
}

// ---------------- merge 逻辑差分 ----------------

fn merge_groups() -> HashMap<&'static str, Vec<CellValue>> {
    HashMap::from([
        ("same", vec!["x", "x", "x"].into_iter().map(CellValue::scalar).collect()),
        (
            "mixed",
            vec!["x", "y", "x", "x"].into_iter().map(CellValue::scalar).collect(),
        ),
        ("single", vec!["x"].into_iter().map(CellValue::scalar).collect()),
        ("tail", vec!["y", "x", "x"].into_iter().map(CellValue::scalar).collect()),
        ("head", vec!["x", "x", "y"].into_iter().map(CellValue::scalar).collect()),
    ])
}

#[test]
fn differential_merge_pos() {
    let groups = merge_groups();
    let pro = make_pro(
        ProVariant::KoiPro,
        "节点名称",
        table_from_json(&baseline()["input"]["pro"]),
        test_cfg(),
    );
    for case in baseline()["merge_pos"].as_array().unwrap() {
        let name = case[0].as_str().unwrap();
        let idx = case[1].as_u64().unwrap() as usize;
        let list = &groups[name];
        let exp = &case[2];
        let (ofs, text, line) = pro.merge_pos(list, idx);
        assert_eq!(ofs, exp[0].as_f64().unwrap(), "merge_pos {name}[{idx}] ofs");
        assert_eq!(text, exp[1].as_bool().unwrap(), "merge_pos {name}[{idx}] text");
        assert_eq!(line, exp[2].as_bool().unwrap(), "merge_pos {name}[{idx}] line");
    }
}

#[test]
fn differential_merge_pos_pro() {
    let groups = merge_groups();
    let pro = make_pro(
        ProVariant::KoiPro,
        "节点名称",
        table_from_json(&baseline()["input"]["pro"]),
        test_cfg(),
    );
    for case in baseline()["merge_pos"].as_array().unwrap() {
        let name = case[0].as_str().unwrap();
        let idx = case[1].as_u64().unwrap() as usize;
        let list = &groups[name];
        let exp = &case[3];
        let (ofs, text, line) = pro.merge_pos_pro(list, idx);
        assert_eq!(ofs, exp[0].as_f64().unwrap(), "merge_pos_pro {name}[{idx}] ofs");
        assert_eq!(text, exp[1].as_bool().unwrap(), "merge_pos_pro {name}[{idx}] text");
        assert_eq!(line, exp[2].as_bool().unwrap(), "merge_pos_pro {name}[{idx}] line");
    }
}

#[test]
fn differential_merge_info() {
    let groups = merge_groups();
    let mut cfg = test_cfg();
    cfg.no_footer = true;
    // TopoOutbound 实例（merge_info 是 KoiDraw 上的方法，TopoOutbound 继承）
    let kd = make_koi(
        KoiVariant::TopoOutbound,
        "入口",
        {
            let mut t = InfoTable::new();
            t.insert(
                "入口",
                vec![CellValue::scalar("a"), CellValue::scalar("a"), CellValue::scalar("b")],
            );
            t
        },
        cfg,
    );
    for case in baseline()["merge_info"].as_array().unwrap() {
        let name = case[0].as_str().unwrap();
        let idx = case[1].as_u64().unwrap() as usize;
        let list = &groups[name];
        let (ofs, ok, line) = kd.merge_info_public(list, idx);
        assert_eq!(ofs, case[2].as_f64().unwrap(), "merge_info {name}[{idx}] ofs");
        assert_eq!(ok, case[3].as_bool().unwrap(), "merge_info {name}[{idx}] ok");
        assert_eq!(line, case[4].as_bool().unwrap(), "merge_info {name}[{idx}] line");
    }
}

// ---------------- KoiDraw 布局差分 ----------------

#[test]
fn differential_koi_basic_layout() {
    let kd = make_koi(
        KoiVariant::Koi,
        "节点名称",
        table_from_json(&baseline()["input"]["basic"]),
        test_cfg(),
    );
    let exp = &baseline()["koi_basic"];
    assert_eq!(kd.get_key_list(), strings(&exp["key_list"]), "key_list");
    assert_eq!(kd.width_list, ints(&exp["width_list"]), "width_list");
    assert_eq!(kd.width, exp["width"].as_i64().unwrap(), "width");
    assert_eq!(kd.height, exp["height"].as_i64().unwrap(), "height");
    assert_eq!(
        kd.cfg.speed_block_width,
        exp["speed_block_width"].as_i64().unwrap(),
        "speed_block_width"
    );
    assert_eq!(
        kd.get_basedata_width(),
        exp["basedata_width"].as_i64().unwrap(),
        "basedata_width"
    );
    assert_eq!(kd.footer1(), exp["footer1"].as_str().unwrap(), "footer1");
    assert_eq!(kd.footer2("🕐", "TZMASK"), exp["footer2"].as_str().unwrap(), "footer2");
}

#[test]
fn differential_koi_nofooter_layout() {
    let mut cfg = test_cfg();
    cfg.no_footer = true;
    let kd = make_koi(
        KoiVariant::Koi,
        "节点名称",
        table_from_json(&baseline()["input"]["basic"]),
        cfg,
    );
    let exp = &baseline()["koi_nofooter"];
    assert_eq!(kd.width, exp["width"].as_i64().unwrap(), "width");
    assert_eq!(kd.width_list, ints(&exp["width_list"]), "width_list");
}

#[test]
fn differential_hit_color() {
    let kd = make_koi(
        KoiVariant::Koi,
        "节点名称",
        table_from_json(&baseline()["input"]["basic"]),
        test_cfg(),
    );
    for case in baseline()["hit_color"].as_array().unwrap() {
        let key = case[0].as_str().unwrap();
        let content = case[1].as_str().unwrap();
        let exp = &case[2];
        let c = kd.hit_color(key, content);
        assert_eq!(
            c.value,
            exp["value"].as_str().unwrap(),
            "hit_color({key:?},{content:?}) value"
        );
        assert_eq!(
            c.end_color,
            exp["end_color"].as_str().unwrap(),
            "hit_color({key:?},{content:?}) end_color"
        );
        assert_eq!(
            c.alpha,
            exp["alpha"].as_i64().unwrap(),
            "hit_color({key:?},{content:?}) alpha"
        );
    }
}

// ---------------- Pro 布局差分 ----------------

fn assert_layout(got: &ProDraw, exp: &Value, tag: &str) {
    assert_eq!(got.inner.get_key_list(), strings(&exp["key_list"]), "{tag} key_list");
    assert_eq!(got.inner.width, exp["width"].as_i64().unwrap(), "{tag} width");
    assert_eq!(got.inner.height, exp["height"].as_i64().unwrap(), "{tag} height");
    assert_eq!(got.inner.width_list, ints(&exp["width_list"]), "{tag} width_list");
}

#[test]
fn differential_koi_pro_layout() {
    let pro = make_pro(
        ProVariant::KoiPro,
        "节点名称",
        table_from_json(&baseline()["input"]["pro"]),
        test_cfg(),
    );
    assert_layout(&pro, &baseline()["koi_pro"], "koi_pro");
    assert_eq!(
        pro.slave_count,
        baseline()["koi_pro"]["slave_count"].as_u64().unwrap() as usize
    );
}

#[test]
fn differential_topo_pro_layout() {
    let tin = make_pro(
        ProVariant::TopoInboundPro,
        "地区",
        table_from_json(&baseline()["input"]["pro_renamed_in"]),
        test_cfg(),
    );
    assert_layout(&tin, &baseline()["topo_in_pro"], "topo_in_pro");
    let tout = make_pro(
        ProVariant::TopoOutboundPro,
        "入口",
        table_from_json(&baseline()["input"]["pro_renamed_out"]),
        test_cfg(),
    );
    assert_layout(&tout, &baseline()["topo_out_pro"], "topo_out_pro");
}
