//! 配置子系统，对应 Python 的 `utils/types/base.py`、`manager.py`、`config.py`。
//!
//! 已落地：
//! - [`rename`]：键名规范化（`-` ↔ `_`）与空值清理，逐行对齐原版。
//! - [`model`]：完整 `KoiConfig` 类型树、加载、`to_dict`/`to_yaml`/`to_json`、
//!   `apply_patch`、`safe_copy`。
//! - [`hooks`]：重载钩子注册表（`add_reload_hook` / `notify_reload`）。
//! - [`loader`]：启动查找顺序与内置 App 凭据。

pub mod hooks;
pub mod loader;
pub mod model;
pub mod rename;

pub use hooks::{ReloadHook, ReloadHooks};

pub use loader::{
    BotCredentials, ConfigSource, LoadedConfig, default_candidates, load_file, load_from_dir, load_from_env,
    redact_token,
};

pub use model::{
    AgeCfg, AiohttpWsSlave, BackGroundColor, BotCfg, CallbackCfg, ClashCfg, Color, ColorCfg, Command, CoreCfg,
    EmojiCfg, FullTCoreCfg, HealtCheckCfg, ImageCfg, KoiConfig, MiaoSpeedSlave, MihomoCfg, NetworkCfg, ParsedSlave,
    Pixel, Rule, RuntimeCfg, Script, ScriptCfg, SlaveConfig, SlaveOption, SubConverterCfg, SubConverterTemplateCfg,
    SubscriptionCfg, TranslationCfg, UserbotCfg, WmCfg, admin_ids, is_valid_log_level, log_level_no, sort_alias,
    speed_format_from_str,
};

pub use rename::{
    ensure_ascii_escape, remove_none_values, rename_to_internal, rename_to_internal_deep, rename_to_obj,
    rename_to_yaml, rename_to_yaml_deep, to_canonical_json, to_compact_json,
};
