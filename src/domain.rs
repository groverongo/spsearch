//! Items, their documents and tags, and the rules they follow.
//!
//! This only depends on the standard library and on jiff, for times. It knows
//! nothing about where data is kept or how it's drawn.

mod documents;
mod filter;
mod item;
mod tag;

pub use documents::{Scan, ScanError, is_document};
pub use filter::{CreatedRange, ItemFilter};
pub use item::{ItemRecord, MAX_TAGS, Status, check_details, simplified_path};
pub use tag::{Color, Tag};
