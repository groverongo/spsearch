use std::{io, rc::Rc};

use gpui::{Rgba, SharedString, rgb};

use super::{
    item::{ItemRecord, MAX_TAGS},
    tag::Tag,
};
use crate::theme;

/// Where a [`Catalog`] is kept.
pub trait Store {
    fn load(&self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)>;
    fn save_items(&self, items: &[Rc<ItemRecord>]) -> io::Result<()>;
    fn save_tags(&self, tags: &[Tag]) -> io::Result<()>;
}

/// Starts empty and keeps nothing.
#[cfg(any(test, not(feature = "mock")))]
pub struct MemoryStore;

#[cfg(any(test, not(feature = "mock")))]
impl Store for MemoryStore {
    fn load(&self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
        Ok(Default::default())
    }

    fn save_items(&self, _: &[Rc<ItemRecord>]) -> io::Result<()> {
        Ok(())
    }

    fn save_tags(&self, _: &[Tag]) -> io::Result<()> {
        Ok(())
    }
}

/// All items, and all tags they can have.
///
/// Errors are messages for the user, and leave the catalog unchanged.
pub struct Catalog {
    items: Vec<Rc<ItemRecord>>,
    tags: Vec<Tag>,
    store: Box<dyn Store>,
}

impl Catalog {
    pub fn load(store: impl Store + 'static) -> io::Result<Self> {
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
        if item.title.is_empty() {
            return Err("Enter a title".into());
        }
        if item.path.is_empty() {
            return Err("Enter a directory path".into());
        }
        if item.tags.len() > MAX_TAGS {
            return Err(format!("Choose up to {MAX_TAGS} tags").into());
        }
        if self.items.iter().any(|other| other.path == item.path) {
            return Err("This directory has already been added".into());
        }

        self.items.insert(0, Rc::new(item));
        self.store.save_items(&self.items).map_err(|error| {
            self.items.remove(0);
            format!("Couldn't save the item: {error}").into()
        })
    }

    pub fn add_tag(&mut self, tag: Tag) -> Result<(), SharedString> {
        if tag.name.is_empty() {
            return Err("Enter a name".into());
        }
        let name = tag.name.to_lowercase();
        if self.tags.iter().any(|tag| tag.name.to_lowercase() == name) {
            return Err("There is already a tag with this name".into());
        }

        self.tags.push(tag);
        self.store.save_tags(&self.tags).map_err(|error| {
            self.tags.pop();
            format!("Couldn't save the tag: {error}").into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::item::Status;
    use super::*;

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
        let mut catalog = Catalog::load(MemoryStore).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        assert!(catalog.add_item(item("", "/c")).is_err());
        assert!(catalog.add_item(item("C", "")).is_err());
        assert!(catalog.add_item(item("C", "/a")).is_err());

        let titles: Vec<&str> = catalog.items().iter().map(|item| &*item.title).collect();
        assert_eq!(titles, ["B", "A"]);
    }

    #[test]
    fn tag_names_are_unique_ignoring_case() {
        let mut catalog = Catalog::load(MemoryStore).unwrap();
        catalog.add_tag(tag("Rust")).unwrap();
        assert!(catalog.add_tag(tag("rust")).is_err());
        assert!(catalog.add_tag(tag("")).is_err());
        assert_eq!(catalog.tags().len(), 1);
    }

    #[test]
    fn failed_saves_change_nothing() {
        struct BrokenStore;
        impl Store for BrokenStore {
            fn load(&self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                Ok(Default::default())
            }
            fn save_items(&self, _: &[Rc<ItemRecord>]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn save_tags(&self, _: &[Tag]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
        }

        let mut catalog = Catalog::load(BrokenStore).unwrap();
        assert!(catalog.add_item(item("A", "/a")).is_err());
        assert!(catalog.add_tag(tag("a")).is_err());
        assert!(catalog.items().is_empty() && catalog.tags().is_empty());
    }
}
