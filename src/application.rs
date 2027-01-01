//! What the app can do with items, documents and tags.
//!
//! Adapters that drive the app, such as its window, call [`Catalog`]. What it
//! needs from elsewhere goes through the traits in [`ports`], so this must not
//! depend on any adapter.

mod catalog;
pub mod ports;
mod scan_queue;
mod trace;

pub use catalog::{Catalog, Check, CheckError, NewItem, QueryJob, Step};
#[cfg(test)]
pub use catalog::{EmbedError, Pending};
pub use scan_queue::ScanQueue;
