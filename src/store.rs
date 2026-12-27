//! Items, their documents and tags, and the providers that keep them.

#[cfg(any(test, feature = "mock"))]
mod mock;
// Compiled even when unused, as its dependencies can't be left out.
#[cfg_attr(feature = "mock", allow(dead_code))]
mod sqlite;

use std::{collections::HashSet, io};

use gpui::{Rgba, SharedString};
use jiff::Timestamp;
use serde::Deserialize;

#[cfg(feature = "mock")]
pub use mock::MockStore;
#[cfg(any(test, not(feature = "mock")))]
pub use sqlite::SqliteStore;
#[cfg(not(feature = "mock"))]
pub use sqlite::{Direction, migrate_default};

/// Keeps items, their documents and tags.
pub trait Store {
    /// All items and tags, in the order to show them.
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)>;
    /// Keeps `item` before the others.
    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()>;
    /// Keeps `tag` after the others.
    fn add_tag(&mut self, tag: &Tag) -> io::Result<()>;
    /// Replaces the title and tags of the item at `path`, which must exist.
    fn edit_item(&mut self, path: &str, title: &str, tags: &[SharedString]) -> io::Result<()>;
    /// Changes the status of the item at `path`, which must exist. Disabling it
    /// also removes its documents and forgets its mount point.
    fn set_status(&mut self, path: &str, status: Status) -> io::Result<()>;
    /// Changes where the drive with the item at `path`, which must exist, was
    /// last mounted.
    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()>;
    /// The names of all documents registered for the item at `path`.
    fn documents(&mut self, path: &str) -> io::Result<HashSet<SharedString>>;
    /// Registers a document of the item at `path`, which must exist. This is
    /// saved before it returns, so that processing can continue from there.
    fn add_document(&mut self, path: &str, name: &str) -> io::Result<()>;
    /// Removes a document of the item at `path`, if it's registered.
    fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ItemRecord {
    pub title: SharedString,
    /// Path of the item's directory, which identifies the item.
    pub path: SharedString,
    pub tags: Vec<SharedString>,
    pub created_at: Timestamp,
    pub status: Status,
    /// How many documents are registered.
    #[serde(skip)]
    pub document_count: usize,
    /// Where the drive with the directory was last mounted, if that's known.
    #[serde(default)]
    pub mount_point: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum Status {
    /// All documents were registered when the directory was last scanned.
    Enabled,
    /// Enabled, but some documents still have to be registered or removed.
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
