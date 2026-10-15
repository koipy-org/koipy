//! 本地化子系统，对应 Python 的 `utils/localization/`。
//!
//! - [`parser`]：行内标记（颜色 / 自定义 emoji / 位置占位符）解析。
//! - [`pack`]：语言包加载与「逐字段覆盖」语义。
//! - [`color`]：颜色表达式解析（与 `PIL.ImageColor.getrgb` 对齐）。

pub mod color;
pub mod markdown;
pub mod pack;
pub mod parser;

pub use markdown::{EntityKind, TextEntity, parse_markdown};
pub use pack::{LanguagePack, denormalize_key, normalize_key};
pub use parser::{ColorKind, LocColor, LocMetadata, LocParser, LocSpan, format_args, loc_button, loc_text, parse_loc};
