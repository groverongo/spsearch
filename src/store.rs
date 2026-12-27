//! Items and tags, and the providers that keep them.

#[cfg(any(test, feature = "mock"))]
mod mock;
// Compiled even when unused, as its dependencies can't be left out.
#[cfg_attr(feature = "mock", allow(dead_code))]
mod sqlite;

use std::io;

use gpui::{Rgba, SharedString};
use jiff::Timestamp;
use serde::Deserialize;

#[cfg(feature = "mock")]
pub use mock::MockStore;
#[cfg(any(test, not(feature = "mock")))]
pub use sqlite::SqliteStore;
#[cfg(not(feature = "mock"))]
pub use sqlite::{Direction, migrate_default};

/// Keeps items and tags.
pub trait Store {
    /// All items and tags, in the order to show them.
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)>;
    /// Keeps `item` before the others.
    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()>;
    /// Keeps `tag` after the others.
    fn add_tag(&mut self, tag: &Tag) -> io::Result<()>;
    /// Replaces the title and tags of the item at `path`, which must exist.
    fn edit_item(&mut self, path: &str, title: &str, tags: &[SharedString]) -> io::Result<()>;
    /// Changes the status of the item at `path`, which must exist.
    fn set_status(&mut self, path: &str, status: Status) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ItemRecord {
    pub title: SharedString,
    /// Path of the item's directory, which identifies the item.
    pub path: SharedString,
    pub tags: Vec<SharedString>,
    pub created_at: Timestamp,
    pub status: Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum Status {
    Enabled,
    /// Enabled, but idle.
    Idle,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Tag {
    /// Identifies the tag; items refer to it by this name.
    pub name: SharedString,
    pub description: SharedString,
    pub color: Rgba,
}
