//! Loads, validates, and serializes bot configuration.

pub mod hooks;
pub mod loader;
pub mod model;
pub mod rename;
mod save;

pub use hooks::{ReloadHook, ReloadHooks};

pub use loader::{
    BotCredentials, ConfigSource, LoadedConfig, default_candidates, load_file, load_from_dir, load_from_dirs,
    load_from_env, redact_token,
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
