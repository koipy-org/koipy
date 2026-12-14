//! Loads language packs and renders localized messages.

pub mod color;
pub mod markdown;
pub mod pack;
pub mod parser;

pub use markdown::{EntityKind, TextEntity, parse_markdown};
pub use pack::{LanguagePack, denormalize_key, normalize_key};
pub use parser::{ColorKind, LocColor, LocMetadata, LocParser, LocSpan, format_args, loc_button, loc_text, parse_loc};
