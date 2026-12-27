use std::io;

use gpui::SharedString;

use super::{ItemRecord, Status, Store, Tag};

const ITEMS: &[u8] = include_bytes!("../../mock/items.json");
const TAGS: &[u8] = include_bytes!("../../mock/tags.json");

/// Starts with the items and tags in `mock/`, to try the app with sample data.
/// Changes are only kept in memory.
pub struct MockStore {
    items: Vec<ItemRecord>,
    tags: Vec<Tag>,
}

impl MockStore {
    pub fn new() -> Self {
        Self {
            items: serde_json::from_slice(ITEMS).expect("mock items should be valid"),
            tags: serde_json::from_slice(TAGS).expect("mock tags should be valid"),
        }
    }

    fn item_mut(&mut self, path: &str) -> io::Result<&mut ItemRecord> {
        let item = self.items.iter_mut().find(|item| item.path == path);
        Ok(item.ok_or(io::ErrorKind::NotFound)?)
    }
}

impl Store for MockStore {
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
        Ok((self.items.clone(), self.tags.clone()))
    }

    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()> {
        self.items.insert(0, item.clone());
        Ok(())
    }

    fn add_tag(&mut self, tag: &Tag) -> io::Result<()> {
        self.tags.push(tag.clone());
        Ok(())
    }

    fn edit_item(&mut self, path: &str, title: &str, tags: &[SharedString]) -> io::Result<()> {
        let item = self.item_mut(path)?;
        item.title = title.to_owned().into();
        item.tags = tags.to_vec();
        Ok(())
    }

    fn set_status(&mut self, path: &str, status: Status) -> io::Result<()> {
        self.item_mut(path)?.status = status;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_items_only_have_known_tags() {
        let (items, tags) = MockStore::new().load().unwrap();
        for tag in items.iter().flat_map(|item| &item.tags) {
            assert!(tags.iter().any(|known| known.name == *tag), "{tag}");
        }
    }

    #[test]
    fn changes_last_as_long_as_the_store() {
        let mut store = MockStore::new();
        let (mut items, mut tags) = store.load().unwrap();
        let item = ItemRecord {
            path: "/new".into(),
            ..items[0].clone()
        };
        let tag = Tag {
            name: "new".into(),
            ..tags[0].clone()
        };
        store.add_item(&item).unwrap();
        store.add_tag(&tag).unwrap();
        store.set_status("/new", Status::Disabled).unwrap();
        assert!(store.set_status("/unknown", Status::Idle).is_err());
        let new_tags = ["new".into()];
        store.edit_item("/new", "New", &new_tags).unwrap();
        assert!(store.edit_item("/unknown", "New", &new_tags).is_err());

        items.insert(0, item);
        items[0].title = "New".into();
        items[0].tags = new_tags.to_vec();
        items[0].status = Status::Disabled;
        tags.push(tag);
        assert_eq!(store.load().unwrap(), (items, tags));
    }
}
