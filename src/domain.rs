//! Items, their documents, chunks and tags, and the rules they follow.
//!
//! This only depends on the standard library and on jiff, for times. It knows
//! nothing about where data is kept or how it's drawn.

mod chunks;
mod documents;
mod filter;
mod item;
mod tag;

pub use chunks::{Chunk, split};
pub use documents::{Contents, Document, ReadError, Scan, ScanError, is_document};
pub use filter::{CreatedRange, ItemFilter};
pub use item::{ItemRecord, MAX_TAGS, Status, check_details, simplified_path};
pub use tag::{Color, Tag};
