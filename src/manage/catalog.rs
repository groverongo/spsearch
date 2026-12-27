use std::{io, rc::Rc};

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
    store: Box<dyn Store>,
}

impl Catalog {
    pub fn load(mut store: impl Store + 'static) -> io::Result<Self> {
        let (items, tags) = store.load()?;
        Ok(Self {
            items: items.into_iter().map(Rc::new).collect(),
            tags,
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

    /// Adds an item before the others.
    pub fn add_item(&mut self, item: ItemRecord) -> Result<(), SharedString> {
        check_details(&item.title, &item.tags)?;
        if item.path.is_empty() {
            return Err("Enter a directory path".into());
        }
        // Disabled items count too, so enabling one can't cause a duplicate.
        if let Some(other) = self.items.iter().find(|other| other.path == item.path) {
            return Err(match other.status {
                Status::Enabled | Status::Idle => "This directory has already been added",
                Status::Disabled => {
                    "This directory is disabled. Re-enable it instead of adding it again"
                }
            }
            .into());
        }

        self.store
            .add_item(&item)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        self.items.insert(0, Rc::new(item));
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
        let item = find_item(&mut self.items, path)?;
        let status = item.status.toggled();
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
                Ok((vec![item("Saved", "/saved")], Vec::new()))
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
        assert!(catalog.add_item(item("A", "/a")).is_err());
        assert!(catalog.add_tag(tag("a")).is_err());
        assert!(catalog.toggle_disabled("/saved").is_err());
        let edited = catalog.edit_item("/saved", "New".into(), Vec::new());
        assert!(edited.is_err());
        // There is nothing to save here.
        let unchanged = catalog.edit_item("/saved", "Saved".into(), Vec::new());
        assert!(unchanged.is_ok());
        assert_eq!(catalog.items(), [Rc::new(item("Saved", "/saved"))]);
        assert!(catalog.tags().is_empty());
    }
}
