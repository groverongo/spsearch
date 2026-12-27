use std::path::{Path, PathBuf};

use jiff::Timestamp;

pub const MAX_TAGS: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct ItemRecord {
    pub title: String,
    /// Path of the item's directory, which identifies the item.
    pub path: String,
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub status: Status,
    /// How many documents are registered.
    pub document_count: usize,
    /// Where the drive with the directory was last mounted, if that's known.
    pub mount_point: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// All documents were registered when the directory was last scanned.
    Enabled,
    /// Enabled, but some documents still have to be registered or removed.
    Idle,
    Disabled,
}

impl Status {
    /// The status after disabling an item, or enabling it again.
    pub fn toggled(self) -> Self {
        match self {
            Status::Enabled | Status::Idle => Status::Disabled,
            // Like new items, it starts out idle.
            Status::Disabled => Status::Idle,
        }
    }
}

/// Checks what can be edited about an item. Errors are messages for the user.
pub fn check_details(title: &str, tags: &[String]) -> Result<(), String> {
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    if tags.len() > MAX_TAGS {
        return Err(format!("Choose up to {MAX_TAGS} tags"));
    }
    Ok(())
}

/// Leaves out repeated and trailing separators and `.`, so that a directory is
/// always written the same way. Links and `..` stay, as resolving them would
/// need the directory to exist.
pub fn simplified_path(path: &str) -> String {
    let path: PathBuf = Path::new(path).components().collect();
    path.to_string_lossy().into_owned()
}
