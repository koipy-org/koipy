//! TG-04 选择器状态机 / 分页 / 按钮 / callback URI。
//!
//! 模块划分与 Python 来源的对应关系：
//! - [`api`]      ← `bot/api.py`（Api 常量与 64 字节硬限制）
//! - [`callback_uri`] ← `bot/utils/callback_uri.py`（koipy: URI 构建/解析/legacy 兼容）
//! - [`keyboard`] ← `selector.py` 的 `page_frame` / `_build_content_keyboard` /
//!   `_build_callback_data` 与 `ConfigButtonLabel`（纯函数，已做 Python 差分）
//! - [`selector`] ← 选择器状态机（selection cache、排序目录、guest 阶段机、
//!   多选策略、邀请选项构建）
//! - [`router`]   ← callback 数据到处理动作的路由决策（对应原版各 callback
//!   handler 的分发 if 链）
//! - [`realtime`] ← `bot/impl/query/realtime.py`（实时渲染键盘切换决策）
//! - [`stopspeed`] ← `bot/impl/query/stopspeed.py`（停止测速的连接键推导）

pub mod api;
pub mod callback_uri;
pub mod config_selector;
pub mod guest_view;
pub mod keyboard;
pub mod realtime;
pub mod router;
pub mod rule_selector;
pub mod selector;
pub mod stopspeed;

pub use api::Api;
pub use callback_uri::{KOIPY_SCHEME, build, build_from_api, parse_callback, strip_scheme};
pub use keyboard::{
    CALLBACK_DATA_MAX_LENGTH, ConfigButtonLabel, InlineButton, PageLang, build_callback_data, page_frame,
};
pub use realtime::{
    RealtimeKeyboard, clear_realtime_state, realtime_enabled, realtime_keyboard, realtime_toggle_target,
    set_realtime_enabled,
};
pub use rule_selector::{
    ADMIN_CODE as RULE_ADMIN_CODE, rule_command_board, rule_detail_board, rule_list_board, visible_rule_names,
};
pub use selector::{
    BUILTIN_TASK_TYPES, INVITE_TASK_ALIASES, InviteOption, SelectionCache, TaskFlowStage, VisibleSlave,
    build_invite_options, find_invite_command, get_invite_task_types, invite_builtin_texts, invite_item_selection,
    invite_keyboard, normalize_invite_task_name, script_names, script_selector_buttons_callback,
    script_selector_buttons_initial, slave_multi_selector_buttons, slave_selection_validate, slave_selector_buttons,
    sort_option_from_guest_key, sort_option_value, sort_selector_buttons, submission_keyboard, submission_text,
    visible_slaves,
};
pub use stopspeed::{connection_key, resolve_chat_conn_key, resolve_inline_conn_key};
