//! What the app needs from elsewhere. Adapters implement these traits, and `main`
//! chooses which ones to use.

use std::{collections::HashSet, io, path::Path};

use crate::domain::{ItemRecord, Scan, ScanError, Status, Tag};

/// Keeps items, their documents and tags.
pub trait Store {
    /// All items and tags, in the order to show them.
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)>;
    /// Keeps `item` before the others.
    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()>;
    /// Keeps `tag` after the others.
    fn add_tag(&mut self, tag: &Tag) -> io::Result<()>;
    /// Replaces the title and tags of the item at `path`, which must exist.
    fn edit_item(&mut self, path: &str, title: &str, tags: &[String]) -> io::Result<()>;
    /// Changes the status of the item at `path`, which must exist. Disabling it
    /// also removes its documents and forgets its mount point.
    fn set_status(&mut self, path: &str, status: Status) -> io::Result<()>;
    /// Changes where the drive with the item at `path`, which must exist, was
    /// last mounted.
    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()>;
    /// The names of all documents registered for the item at `path`.
    fn documents(&mut self, path: &str) -> io::Result<HashSet<String>>;
    /// Registers a document of the item at `path`, which must exist. This is
    /// saved before it returns, so that processing can continue from there.
    fn add_document(&mut self, path: &str, name: &str) -> io::Result<()>;
    /// Removes a document of the item at `path`, if it's registered.
    fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()>;
}

/// Finds the documents of items. It knows nothing about which of them are
/// registered. Scans run on other threads.
pub trait DocumentSource: Send + Sync {
    /// Checks that `directory` can be read, and that its drive is mounted if it
    /// was last seen at `mount_point`.
    fn check_directory(&self, directory: &Path, mount_point: Option<&str>)
    -> Result<(), ScanError>;
    /// Finds all documents in `directory`. `mount_point` is where its drive was
    /// last seen.
    ///
    /// What can't be read must be reported as such, or its documents would look
    /// as if they had been deleted.
    fn scan(&self, directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError>;
}
