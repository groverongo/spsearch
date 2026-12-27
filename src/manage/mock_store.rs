use std::{fs, io, path::PathBuf, rc::Rc};

use serde::{Serialize, de::DeserializeOwned};

use super::{catalog::Store, item::ItemRecord, tag::Tag};

const ITEMS_FILE: &str = "items.json";
const TAGS_FILE: &str = "tags.json";

/// Keeps items and tags in JSON files, to try the app without a backend.
pub struct MockStore {
    directory: PathBuf,
}

impl MockStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    fn read<T: DeserializeOwned>(&self, file: &str) -> io::Result<T> {
        Ok(serde_json::from_slice(&fs::read(
            self.directory.join(file),
        )?)?)
    }

    fn write(&self, file: &str, value: &impl Serialize) -> io::Result<()> {
        let json = serde_json::to_string_pretty(value)?;
        fs::write(self.directory.join(file), json + "\n")
    }
}

impl Store for MockStore {
    fn load(&self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
        Ok((self.read(ITEMS_FILE)?, self.read(TAGS_FILE)?))
    }

    fn save_items(&self, items: &[Rc<ItemRecord>]) -> io::Result<()> {
        let items: Vec<&ItemRecord> = items.iter().map(Rc::as_ref).collect();
        self.write(ITEMS_FILE, &items)
    }

    fn save_tags(&self, tags: &[Tag]) -> io::Result<()> {
        self.write(TAGS_FILE, &tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saving what was loaded must reproduce the files in `mock/`, so that
    /// adding an item there only changes the lines about that item.
    #[test]
    fn mock_files_survive_a_round_trip() {
        let source = MockStore::new(concat!(env!("CARGO_MANIFEST_DIR"), "/mock"));
        let (items, tags) = source.load().unwrap();
        for tag in items.iter().flat_map(|item| &item.tags) {
            assert!(tags.iter().any(|known| known.name == *tag), "{tag}");
        }

        let directory = tempfile::tempdir().unwrap();
        let copy = MockStore::new(directory.path());
        let items: Vec<Rc<ItemRecord>> = items.into_iter().map(Rc::new).collect();
        copy.save_items(&items).unwrap();
        copy.save_tags(&tags).unwrap();
        for file in [ITEMS_FILE, TAGS_FILE] {
            let read = |store: &MockStore| fs::read_to_string(store.directory.join(file)).unwrap();
            assert_eq!(read(&source), read(&copy));
        }
    }
}
