//! guest 内联流程的视图构建，对应 Python `selector.py::GuestInlineSelector._view` 系列。
//!
//! 四个阶段（`slave` / `sort` / `script` / `ready`）各自产出一段文本 + 内联键盘；
//! 状态机本身在 [`crate::command::impls::guest`]，这里只负责「画出来」。

use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

use crate::miaospeed::task_types::TaskRequest;
use crate::query::keyboard::{PageLang, page_frame};
use crate::query::selector::GuestStage;
use crate::query::selector::{SelectionCache, script_names, sort_option_rows, visible_slaves};
use crate::query::{Api, InlineButton};

/// 一屏内容：文本 + 可选键盘。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestView {
    pub text: String,
    pub buttons: Option<Vec<Vec<InlineButton>>>,
}

impl GuestView {
    fn text_only(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            buttons: None,
        }
    }
}

fn pack_text(lang: &LanguagePack, key: &str, fallback: &str) -> String {
    lang.get(key).unwrap_or(fallback).to_string()
}

/// 按钮文案：走 `loc_button` 剥掉颜色标记（与原版 `LocalizedInlineKeyboardButton` 一致）。
fn button(lang: &LanguagePack, key: &str, fallback: &str, callback: impl Into<String>) -> InlineButton {
    let raw = pack_text(lang, key, fallback);
    InlineButton::localized(&raw, callback)
}

/// 对应 `GuestInlineSelector.initial_view`：算出首屏阶段并渲染。
pub fn initial_view(
    request: &TaskRequest,
    selection: &mut SelectionCache,
    config: &KoiConfig,
    lang: &LanguagePack,
) -> (GuestStage, GuestView) {
    let stage = crate::command::impls::guest::next_guest_stage(request);
    (stage, stage_view(stage, request, selection, config, lang))
}

/// 对应 `GuestInlineSelector._view`。
pub fn stage_view(
    stage: GuestStage,
    request: &TaskRequest,
    selection: &mut SelectionCache,
    config: &KoiConfig,
    lang: &LanguagePack,
) -> GuestView {
    match stage {
        GuestStage::Slave => slave_view(selection, config, lang),
        GuestStage::Sort => sort_view(lang),
        GuestStage::Script => script_view(selection, config, lang),
        GuestStage::Ready => GuestView::text_only(format!(
            "{}{}{}",
            pack_text(lang, "submit", ""),
            pack_text(lang, "task_name", ""),
            request.task.site
        )),
    }
}

/// 对应 `_slave_view`：按 `page_frame(5 行 × 1 列)` 分页，末行「取消 / 确定」。
fn slave_view(selection: &mut SelectionCache, config: &KoiConfig, lang: &LanguagePack) -> GuestView {
    let visible = visible_slaves(config);
    selection.slave_options = visible.iter().map(|s| s.id.clone()).collect();
    let page = selection.slave_page.max(1);
    let selected = selection.slaves.clone();
    let labels: Vec<String> = visible
        .iter()
        .map(|s| {
            if selected.iter().any(|id| id == &s.id) {
                format!("✅ {}", s.comment)
            } else {
                s.comment.clone()
            }
        })
        .collect();
    // guest 用「下标」而不是 id 作为回调（原版 `call_content=[str(index) ...]`）。
    let call_content: Vec<String> = (0..visible.len()).map(|i| i.to_string()).collect();
    let mut board = page_frame(
        &PageLang::from_pack(lang),
        &format!("{}p/", Api::GUEST),
        &format!("{}s:", Api::GUEST),
        &labels,
        "",
        page,
        5,
        1,
        Some(&call_content),
    );
    board.push(vec![
        button(lang, "b_cancel", "取消", format!("{}x", Api::GUEST)),
        button(lang, "b_ok2", "确定", format!("{}ok", Api::GUEST)),
    ]);
    GuestView {
        text: pack_text(lang, "slave_multi_select", "请选择多个测试后端(可多选):"),
        buttons: Some(board),
    }
}

/// 对应 `_sort_view`：版式与普通消息的排序键盘一致（见 [`sort_option_rows`]），
/// 末行换成 guest 的「取消」。
///
/// 注意：原版 `_sort_view` 是按 `SortOptionCatalog.OPTIONS` 原序两两配对，与
/// `SortSelector.update` 的矩阵不同（`origin` 独占一行、`rrtt/rtt` 在前等）。
/// Rust 侧统一成聊天路径的版式，见 `docs/compat/known-issues.md` FIX-006。
fn sort_view(lang: &LanguagePack) -> GuestView {
    let mut rows = sort_option_rows(lang, |option| format!("{}o:{}", Api::GUEST, option.guest_key));
    rows.push(vec![button(lang, "b_cancel", "取消", format!("{}x", Api::GUEST))]);
    GuestView {
        text: pack_text(lang, "sort_select", "请选择排序方式:"),
        buttons: Some(rows),
    }
}

/// 对应 `_script_view`：10 条/页、每行 2 个，末尾是翻页 + 快捷项 + 取消/确定。
fn script_view(selection: &mut SelectionCache, config: &KoiConfig, lang: &LanguagePack) -> GuestView {
    const PAGE_SIZE: i64 = 10;
    let options = script_names(config);
    let max_page = ((options.len() as i64 + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = selection.script_page.max(1).min(max_page);
    selection.script_page = page;
    let start = ((page - 1) * PAGE_SIZE) as usize;
    let end = (start + PAGE_SIZE as usize).min(options.len());

    let mut rows: Vec<Vec<InlineButton>> = Vec::new();
    let mut row: Vec<InlineButton> = Vec::new();
    for (index, name) in options.iter().enumerate().take(end).skip(start) {
        let label = if selection.selected.contains(name) {
            format!("✅ {name}")
        } else {
            name.clone()
        };
        row.push(InlineButton::localized(&label, format!("{}i:{index}", Api::GUEST)));
        if row.len() == 2 {
            rows.push(std::mem::take(&mut row));
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows.push(vec![
        button(lang, "page1", "<", format!("{}p:{}", Api::GUEST, (page - 1).max(1))),
        InlineButton::localized(&format!("{page}/{max_page}"), "blank"),
        button(
            lang,
            "page2",
            ">",
            format!("{}p:{}", Api::GUEST, (page + 1).min(max_page)),
        ),
    ]);
    rows.push(vec![
        button(lang, "b_alive", "存活", format!("{}q:ping", Api::GUEST)),
        button(lang, "b_speed", "测速", format!("{}q:speed", Api::GUEST)),
    ]);
    rows.push(vec![
        button(lang, "b_uspeed", "上传", format!("{}q:uspeed", Api::GUEST)),
        button(lang, "b_topo", "拓扑", format!("{}q:topo", Api::GUEST)),
    ]);
    rows.push(vec![
        button(lang, "b_reverse", "反转", format!("{}q:reverse", Api::GUEST)),
        button(lang, "b_all", "全测", format!("{}q:all", Api::GUEST)),
    ]);
    rows.push(vec![
        button(lang, "b_cancel", "取消", format!("{}x", Api::GUEST)),
        button(lang, "b_ok", "确定", format!("{}ok", Api::GUEST)),
    ]);
    GuestView {
        text: pack_text(lang, "script_select", "请选择要测试的脚本名称:"),
        buttons: Some(rows),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use koipy_core::localization::pack::LanguagePack;

    fn lang() -> LanguagePack {
        crate::state::builtin_language().clone()
    }

    fn request_with(slaves: usize, sort: bool, items: usize) -> TaskRequest {
        let mut request = TaskRequest::default();
        request.task.site = "example.com".to_string();
        for i in 0..slaves {
            request.slaves.push(koipy_core::config::model::MiaoSpeedSlave {
                id: Some(format!("s{i}")),
                comment: format!("后端{i}"),
                ..Default::default()
            });
        }
        if sort {
            request.runtime.sort = Some("订阅原序".to_string());
        }
        for i in 0..items {
            request.items.push(koipy_core::types::items::ItemType {
                name: format!("item{i}"),
                script: None,
            });
        }
        request
    }

    #[test]
    fn initial_view_picks_stage_and_builds_buttons() {
        let mut config = KoiConfig::default();
        // 脚本页的内容来自 `scriptConfig.scripts`（默认配置里为空）。
        config.scriptConfig = Some(koipy_core::config::model::ScriptCfg {
            scripts: vec![
                koipy_core::config::model::Script {
                    name: "ping".to_string(),
                    ..Default::default()
                },
                koipy_core::config::model::Script {
                    name: "speed".to_string(),
                    ..Default::default()
                },
            ],
        });
        let lang = lang();

        // 没有后端 → 后端选择页，末行是取消/确定。
        let mut selection = SelectionCache::default();
        let (stage, view) = initial_view(&request_with(0, false, 0), &mut selection, &config, &lang);
        assert_eq!(stage, GuestStage::Slave);
        let board = view.buttons.unwrap();
        let last = board.last().unwrap();
        assert_eq!(last[0].callback_data, format!("{}x", Api::GUEST));
        assert_eq!(last[1].callback_data, format!("{}ok", Api::GUEST));

        // 有后端无排序 → 排序页。
        let mut selection = SelectionCache::default();
        let (stage, view) = initial_view(&request_with(1, false, 0), &mut selection, &config, &lang);
        assert_eq!(stage, GuestStage::Sort);
        assert!(
            view.buttons
                .unwrap()
                .iter()
                .flatten()
                .any(|b| b.callback_data.starts_with(&format!("{}o:", Api::GUEST)))
        );

        // 后端 + 排序都有、没有测项 → 脚本页。
        let mut selection = SelectionCache::default();
        let (stage, view) = initial_view(&request_with(1, true, 0), &mut selection, &config, &lang);
        assert_eq!(stage, GuestStage::Script);
        assert!(
            view.buttons
                .unwrap()
                .iter()
                .flatten()
                .any(|b| b.callback_data.starts_with(&format!("{}i:", Api::GUEST)))
        );

        // 全都有 → ready，无键盘。
        let mut selection = SelectionCache::default();
        let (stage, view) = initial_view(&request_with(1, true, 1), &mut selection, &config, &lang);
        assert_eq!(stage, GuestStage::Ready);
        assert!(view.buttons.is_none());
        assert!(view.text.contains("example.com"));
    }

    /// guest 排序键盘的版式必须与普通消息的排序键盘一致（FIX-006）。
    ///
    /// 原版 `_sort_view` 是按 `SortOptionCatalog.OPTIONS` 原序两两配对，和
    /// `SortSelector.update` 的矩阵不同；Rust 侧统一成聊天路径版式，这里锁住
    /// 行数、每行数量与顺序。
    #[test]
    fn sort_view_layout_matches_chat_selector() {
        let lang = lang();
        let mut selection = SelectionCache::default();
        let view = stage_view(
            GuestStage::Sort,
            &TaskRequest::default(),
            &mut selection,
            &KoiConfig::default(),
            &lang,
        );
        let board = view.buttons.expect("排序页应有键盘");

        // 5 行排序项 + 1 行取消，和 `sort_selector_buttons` 的行数一致。
        assert_eq!(board.len(), 6, "排序页应为 6 行");

        // 每行的 callback 顺序：origin 独占一行，之后两两成组。
        let callbacks: Vec<Vec<&str>> = board
            .iter()
            .map(|row| row.iter().map(|b| b.callback_data.as_str()).collect())
            .collect();
        // 排序项用 guest 键（`o` / `rh` / `h` / `as` / `ras` / `ms` / `rms`），
        // 不是 `normal_key`。
        let guest = Api::GUEST;
        assert_eq!(
            callbacks,
            vec![
                vec![format!("{guest}o:o")],
                vec![format!("{guest}o:rrtt"), format!("{guest}o:rtt")],
                vec![format!("{guest}o:rh"), format!("{guest}o:h")],
                vec![format!("{guest}o:as"), format!("{guest}o:ras")],
                vec![format!("{guest}o:ms"), format!("{guest}o:rms")],
                vec![format!("{guest}x")],
            ]
        );
    }

    /// 两条路径共用 `sort_option_rows`，所以按钮文案（剥掉颜色标记后）必须逐字相同。
    #[test]
    fn sort_view_labels_match_chat_selector() {
        let lang = lang();
        let mut selection = SelectionCache::default();
        let view = stage_view(
            GuestStage::Sort,
            &TaskRequest::default(),
            &mut selection,
            &KoiConfig::default(),
            &lang,
        );
        let guest_board = view.buttons.expect("排序页应有键盘");
        let chat_board = crate::query::selector::sort_selector_buttons(&lang);

        // 前 5 行是排序项，文案需一一对应（末行一个是取消、一个是关闭页，故不比）。
        let guest_labels: Vec<Vec<&str>> = guest_board[..5]
            .iter()
            .map(|row| row.iter().map(|b| b.text.as_str()).collect())
            .collect();
        let chat_labels: Vec<Vec<&str>> = chat_board[..5]
            .iter()
            .map(|row| row.iter().map(|b| b.text.as_str()).collect())
            .collect();
        assert_eq!(guest_labels, chat_labels);
    }
}
