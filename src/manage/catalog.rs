use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{Rgba, SharedString, rgb};

use super::item::MAX_TAGS;
use crate::{
    store::{ItemRecord, Status, Store, Tag},
    theme,
};

/// All items, and all tags they can have.
///
/// Errors are messages for the user, and leave the catalog unchanged.
pub struct Catalog {
    items: Vec<Rc<ItemRecord>>,
    tags: Vec<Tag>,
    /// Paths of the items being processed, which can't be changed meanwhile.
    /// This isn't saved, so they're idle again if the app closes.
    processing: HashSet<SharedString>,
    store: Box<dyn Store>,
}

impl Catalog {
    pub fn load(mut store: impl Store + 'static) -> io::Result<Self> {
        let (items, tags) = store.load()?;
        Ok(Self {
            items: items.into_iter().map(Rc::new).collect(),
            tags,
            processing: HashSet::new(),
            store: Box::new(store),
        })
    }

    pub fn items(&self) -> &[Rc<ItemRecord>] {
        &self.items
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    /// The color of the tag called `name`, or a neutral one if it's unknown.
    pub fn tag_color(&self, name: &SharedString) -> Rgba {
        self.tags
            .iter()
            .find(|tag| tag.name == *name)
            .map_or(rgb(theme::MUTED_TEXT), |tag| tag.color)
    }

    /// Adds an item before the others. Its path is saved in its simplest form.
    pub fn add_item(&mut self, mut item: ItemRecord) -> Result<(), SharedString> {
        check_details(&item.title, &item.tags)?;
        if item.path.is_empty() {
            return Err("Enter a directory path".into());
        }
        let path = Path::new(item.path.as_str());
        if !path.is_absolute() {
            return Err("Enter the full path of the directory".into());
        }
        // Disabled items count too, so enabling one can't cause a duplicate.
        // Comparing them as paths also finds those saved before paths were
        // simplified.
        let same_path = |other: &&Rc<ItemRecord>| Path::new(other.path.as_str()) == path;
        if let Some(other) = self.items.iter().find(same_path) {
            return Err(match other.status {
                Status::Enabled | Status::Idle => "This directory has already been added",
                Status::Disabled => {
                    "This directory is disabled. Re-enable it instead of adding it again"
                }
            }
            .into());
        }
        item.path = simplified(path);

        self.store
            .add_item(&item)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        self.items.insert(0, Rc::new(item));
        Ok(())
    }

    pub fn is_processing(&self, path: &str) -> bool {
        self.processing.contains(path)
    }

    /// Locks the idle item at `path` until [`Self::finish_processing`].
    pub fn start_processing(&mut self, path: &str) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        let item = find_item(&mut self.items, path)?;
        if item.status != Status::Idle {
            return Err("Only idle directories can be processed".into());
        }
        self.processing.insert(item.path.clone());
        Ok(())
    }

    /// Unlocks the item at `path` and enables it. If that can't be saved, the
    /// item is idle again.
    pub fn finish_processing(&mut self, path: &str) -> Result<(), SharedString> {
        self.processing.remove(path);
        self.set_status(path, Status::Enabled)
    }

    fn check_unlocked(&self, path: &str) -> Result<(), SharedString> {
        if self.is_processing(path) {
            return Err("This directory is being processed. Try again once it's done".into());
        }
        Ok(())
    }

    /// Replaces the title and tags of the item at `path`. The path itself can't
    /// be changed, as it identifies the item.
    pub fn edit_item(
        &mut self,
        path: &str,
        title: SharedString,
        tags: Vec<SharedString>,
    ) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        check_details(&title, &tags)?;
        let item = find_item(&mut self.items, path)?;
        // Saving this would make the item look recently updated.
        if item.title == title && item.tags == tags {
            return Ok(());
        }
        self.store
            .edit_item(path, &title, &tags)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        let item = Rc::make_mut(item);
        item.title = title;
        item.tags = tags;
        Ok(())
    }

    /// Disables the item at `path`, or enables it again if it's disabled.
    pub fn toggle_disabled(&mut self, path: &str) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        let status = find_item(&mut self.items, path)?.status.toggled();
        self.set_status(path, status)
    }

    fn set_status(&mut self, path: &str, status: Status) -> Result<(), SharedString> {
        let item = find_item(&mut self.items, path)?;
        self.store
            .set_status(path, status)
            .map_err(|error| format!("Couldn't change the status of {}: {error}", item.title))?;
        Rc::make_mut(item).status = status;
        Ok(())
    }

    pub fn add_tag(&mut self, tag: Tag) -> Result<(), SharedString> {
        if tag.name.is_empty() {
            return Err("Enter a name".into());
        }
        let name = tag.name.to_lowercase();
        if self.tags.iter().any(|tag| tag.name.to_lowercase() == name) {
            return Err("There is already a tag with this name".into());
        }

        self.store
            .add_tag(&tag)
            .map_err(|error| format!("Couldn't save the tag: {error}"))?;
        self.tags.push(tag);
        Ok(())
    }
}

/// Checks what can be edited about an item.
fn check_details(title: &str, tags: &[SharedString]) -> Result<(), SharedString> {
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    if tags.len() > MAX_TAGS {
        return Err(format!("Choose up to {MAX_TAGS} tags").into());
    }
    Ok(())
}

/// Leaves out repeated and trailing separators and `.`, so that a directory is
/// always written the same way. Links and `..` stay, as resolving them would
/// need the directory to exist.
fn simplified(path: &Path) -> SharedString {
    let path: PathBuf = path.components().collect();
    path.to_string_lossy().into_owned().into()
}

fn find_item<'a>(
    items: &'a mut [Rc<ItemRecord>],
    path: &str,
) -> Result<&'a mut Rc<ItemRecord>, SharedString> {
    items
        .iter_mut()
        .find(|item| item.path == path)
        .ok_or("This directory is no longer in the list".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SqliteStore;

    fn item(title: &'static str, path: &'static str) -> ItemRecord {
        ItemRecord {
            title: title.into(),
            path: path.into(),
            tags: Vec::new(),
            created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            status: Status::Enabled,
        }
    }

    fn tag(name: &'static str) -> Tag {
        Tag {
            name: name.into(),
            description: "".into(),
            color: rgb(theme::TAG_COLORS[0]),
        }
    }

    /// Checks that the store has the same items and tags as the catalog.
    fn assert_saved(catalog: &mut Catalog) {
        let (items, tags) = catalog.store.load().unwrap();
        let items: Vec<_> = items.into_iter().map(Rc::new).collect();
        assert_eq!(catalog.items(), items);
        assert_eq!(catalog.tags(), tags);
    }

    #[test]
    fn changes_are_saved_as_shown() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("a")).unwrap();
        catalog.add_item(item("A", "/a/")).unwrap();
        assert_saved(&mut catalog);
        catalog
            .edit_item("/a", "New".into(), vec!["a".into()])
            .unwrap();
        assert_saved(&mut catalog);
        // From enabled to disabled, idle and enabled again.
        catalog.toggle_disabled("/a").unwrap();
        assert_saved(&mut catalog);
        catalog.toggle_disabled("/a").unwrap();
        assert_saved(&mut catalog);
        catalog.start_processing("/a").unwrap();
        catalog.finish_processing("/a").unwrap();
        assert_saved(&mut catalog);
    }

    #[test]
    fn directories_cannot_be_added_again_with_another_spelling() {
        const SPELLINGS: [&str; 4] = ["/a/b", "/a/b/", "//a//b", "/a/./b"];
        for saved in SPELLINGS {
            let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
            catalog.add_item(item("A", saved)).unwrap();
            assert_eq!(catalog.items()[0].path, "/a/b");

            // Older versions of the app saved paths as they were entered.
            let mut store = SqliteStore::in_memory();
            store.add_item(&item("A", saved)).unwrap();
            let mut older = Catalog::load(store).unwrap();
            for added in SPELLINGS {
                assert!(catalog.add_item(item("B", added)).is_err(), "{added}");
                assert!(older.add_item(item("B", added)).is_err(), "{added}");
            }
        }
    }

    #[test]
    fn relative_paths_are_rejected() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        for path in ["a", "./a", "../a", "~/a"] {
            assert!(catalog.add_item(item("A", path)).is_err(), "{path}");
        }
        assert!(catalog.items().is_empty());
    }

    #[test]
    fn new_items_come_first_and_need_a_title_and_unique_path() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        assert!(catalog.add_item(item("", "/c")).is_err());
        assert!(catalog.add_item(item("C", "")).is_err());
        assert!(catalog.add_item(item("C", "/a")).is_err());

        let titles: Vec<&str> = catalog.items().iter().map(|item| &*item.title).collect();
        assert_eq!(titles, ["B", "A"]);
    }

    #[test]
    fn edits_keep_everything_but_the_title_and_tags() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("a")).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        let tags = vec!["a".into()];
        catalog.edit_item("/a", "New".into(), tags.clone()).unwrap();

        let too_many = vec!["a".into(); MAX_TAGS + 1];
        assert!(catalog.edit_item("/a", "".into(), Vec::new()).is_err());
        assert!(catalog.edit_item("/a", "X".into(), too_many).is_err());
        assert!(catalog.edit_item("/c", "X".into(), Vec::new()).is_err());

        let edited = ItemRecord {
            tags,
            ..item("New", "/a")
        };
        assert_eq!(catalog.items(), [item("B", "/b"), edited].map(Rc::new));

        // The tags can change without the title.
        catalog.edit_item("/a", "New".into(), Vec::new()).unwrap();
        assert!(catalog.items()[1].tags.is_empty());
        assert_saved(&mut catalog);
    }

    #[test]
    fn disabled_items_are_enabled_again_as_idle() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        let mut toggle = |path| {
            catalog.toggle_disabled(path).unwrap();
            [0, 1].map(|index| catalog.items()[index].status)
        };
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Disabled]);
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Idle]);
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Disabled]);
        assert!(catalog.toggle_disabled("/c").is_err());
    }

    #[test]
    fn processing_locks_idle_items_and_enables_them() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        let idle = ItemRecord {
            status: Status::Idle,
            ..item("A", "/a")
        };
        catalog.add_item(idle.clone()).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        assert!(catalog.start_processing("/b").is_err());
        assert!(catalog.start_processing("/c").is_err());

        catalog.start_processing("/a").unwrap();
        assert!(catalog.is_processing("/a") && !catalog.is_processing("/b"));
        assert!(catalog.start_processing("/a").is_err());
        assert!(catalog.toggle_disabled("/a").is_err());
        assert!(catalog.edit_item("/a", "X".into(), Vec::new()).is_err());
        assert_eq!(*catalog.items()[1], idle);
        // Other items aren't locked.
        catalog.toggle_disabled("/b").unwrap();

        catalog.finish_processing("/a").unwrap();
        assert!(!catalog.is_processing("/a"));
        assert_eq!(*catalog.items()[1], item("A", "/a"));
        catalog.toggle_disabled("/a").unwrap();
    }

    #[test]
    fn disabled_items_cannot_be_added_again() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.toggle_disabled("/a").unwrap();
        let error = catalog.add_item(item("B", "/a")).unwrap_err();
        assert!(error.contains("disabled"), "{error}");
        assert_eq!(catalog.items().len(), 1);
    }

    #[test]
    fn tag_names_are_unique_ignoring_case() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("Rust")).unwrap();
        assert!(catalog.add_tag(tag("rust")).is_err());
        assert!(catalog.add_tag(tag("")).is_err());
        assert_eq!(catalog.tags().len(), 1);
    }

    #[test]
    fn failed_saves_change_nothing() {
        struct BrokenStore;
        impl Store for BrokenStore {
            fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                let idle = ItemRecord {
                    status: Status::Idle,
                    ..item("Idle", "/idle")
                };
                Ok((vec![item("Saved", "/saved"), idle], Vec::new()))
            }
            fn add_item(&mut self, _: &ItemRecord) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_tag(&mut self, _: &Tag) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn edit_item(&mut self, _: &str, _: &str, _: &[SharedString]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn set_status(&mut self, _: &str, _: Status) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
        }

        let mut catalog = Catalog::load(BrokenStore).unwrap();
        let before = catalog.items().to_vec();
        assert!(catalog.add_item(item("A", "/a")).is_err());
        assert!(catalog.add_tag(tag("a")).is_err());
        assert!(catalog.toggle_disabled("/saved").is_err());
        let edited = catalog.edit_item("/saved", "New".into(), Vec::new());
        assert!(edited.is_err());
        // There is nothing to save here.
        let unchanged = catalog.edit_item("/saved", "Saved".into(), Vec::new());
        assert!(unchanged.is_ok());
        catalog.start_processing("/idle").unwrap();
        assert!(catalog.finish_processing("/idle").is_err());
        assert!(!catalog.is_processing("/idle"));
        assert_eq!(catalog.items(), before);
        assert!(catalog.tags().is_empty());
    }
}
