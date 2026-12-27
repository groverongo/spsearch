use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
};

use jiff::Timestamp;
use serde::Deserialize;

use crate::{
    application::ports::{Embedder, Store},
    domain::{Color, Document, ItemRecord, Status, Tag},
};

const ITEMS: &[u8] = include_bytes!("../../mock/items.json");
const TAGS: &[u8] = include_bytes!("../../mock/tags.json");
/// Relative paths of mock items start here, so that their files can be found.
const DIRECTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/mock");

/// Starts with the items and tags in `mock/`, to try the app with sample data.
/// Changes are only kept in memory.
pub struct MockStore {
    items: Vec<ItemRecord>,
    tags: Vec<Tag>,
    /// The registered documents, by the path of their item.
    documents: HashMap<String, Documents>,
    api_key: Option<String>,
}

/// Each document, by name, with the approach of its embeddings.
type Documents = HashMap<String, (Document, String)>;

/// Makes embeddings that mean nothing, without going online.
pub struct MockEmbedder;

impl Embedder for MockEmbedder {
    fn approach(&self) -> &str {
        "mock"
    }

    /// They only tell texts of different lengths apart.
    fn embed(&self, _: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|text| vec![text.len() as f32]).collect())
    }
}

/// An item in `mock/items.json`.
#[derive(Deserialize)]
struct MockItem {
    title: String,
    path: String,
    tags: Vec<String>,
    created_at: Timestamp,
    #[serde(with = "MockStatus")]
    status: Status,
    #[serde(default)]
    mount_point: Option<String>,
    #[serde(default)]
    documents: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(remote = "Status", rename_all = "lowercase")]
enum MockStatus {
    Enabled,
    Idle,
    Disabled,
}

/// A tag in `mock/tags.json`.
#[derive(Deserialize)]
struct MockTag {
    name: String,
    description: String,
    /// Written as `#rrggbbaa`.
    color: String,
}

impl MockStore {
    pub fn new() -> Self {
        let mock_items: Vec<MockItem> =
            serde_json::from_slice(ITEMS).expect("mock items should be valid");
        let mock_tags: Vec<MockTag> =
            serde_json::from_slice(TAGS).expect("mock tags should be valid");
        let mut documents = HashMap::new();
        let items = mock_items.into_iter().map(|mock| {
            let path = Path::new(DIRECTORY).join(mock.path);
            let item = ItemRecord {
                title: mock.title,
                path: path.to_string_lossy().into_owned(),
                tags: mock.tags,
                created_at: mock.created_at,
                status: mock.status,
                document_count: mock.documents.len(),
                mount_point: mock.mount_point,
            };
            // They look registered, but without any chunks.
            let names = mock.documents.into_iter();
            let without_chunks = names.map(|name| {
                let document = Document {
                    name: name.clone(),
                    ..Document::default()
                };
                (name, (document, String::new()))
            });
            documents.insert(item.path.clone(), without_chunks.collect());
            item
        });
        let tags = mock_tags.into_iter().map(|mock| Tag {
            color: parse_color(&mock.color).expect("mock colors should be like #rrggbbaa"),
            name: mock.name,
            description: mock.description,
        });
        Self {
            items: items.collect(),
            tags: tags.collect(),
            documents,
            api_key: None,
        }
    }

    /// Starts without any items and tags.
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            tags: Vec::new(),
            documents: HashMap::new(),
            api_key: None,
        }
    }

    /// A document with the approach of each of its chunks, if it's registered.
    #[cfg(test)]
    pub fn document(&self, path: &str, name: &str) -> Option<(Document, Vec<String>)> {
        let (document, approach) = self.documents.get(path)?.get(name)?;
        let approaches = vec![approach.clone(); document.chunks.len()];
        Some((document.clone(), approaches))
    }

    fn item_mut(&mut self, path: &str) -> io::Result<&mut ItemRecord> {
        let item = self.items.iter_mut().find(|item| item.path == path);
        Ok(item.ok_or(io::ErrorKind::NotFound)?)
    }
}

fn parse_color(color: &str) -> Option<Color> {
    const DIGITS: usize = "rrggbbaa".len();
    const HEXADECIMAL: u32 = 16;
    let digits = color.strip_prefix('#')?;
    let code = u32::from_str_radix(digits, HEXADECIMAL).ok()?;
    (digits.len() == DIGITS).then_some(Color(code))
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

    fn edit_item(&mut self, path: &str, title: &str, tags: &[String]) -> io::Result<()> {
        let item = self.item_mut(path)?;
        item.title = title.to_owned();
        item.tags = tags.to_vec();
        Ok(())
    }

    fn set_status(&mut self, path: &str, status: Status) -> io::Result<()> {
        let item = self.item_mut(path)?;
        item.status = status;
        if status == Status::Disabled {
            item.document_count = 0;
            item.mount_point = None;
            self.documents.remove(path);
        }
        Ok(())
    }

    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()> {
        self.item_mut(path)?.mount_point = mount_point.map(str::to_owned);
        Ok(())
    }

    fn documents(&mut self, path: &str) -> io::Result<HashSet<String>> {
        let documents = self.documents.get(path);
        Ok(documents
            .map(|documents| documents.keys().cloned().collect())
            .unwrap_or_default())
    }

    fn add_document(&mut self, path: &str, document: &Document, approach: &str) -> io::Result<()> {
        let path = self.item_mut(path)?.path.clone();
        let documents = self.documents.entry(path.clone()).or_default();
        documents
            .entry(document.name.clone())
            .or_insert_with(|| (document.clone(), approach.to_owned()));
        self.item_mut(&path)?.document_count = documents.len();
        Ok(())
    }

    fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()> {
        if let Some(documents) = self.documents.get_mut(path) {
            documents.remove(name);
            self.item_mut(path)?.document_count = documents.len();
        }
        Ok(())
    }

    fn api_key(&mut self) -> io::Result<Option<String>> {
        Ok(self.api_key.clone())
    }

    fn set_api_key(&mut self, key: Option<&str>) -> io::Result<()> {
        self.api_key = key.map(str::to_owned);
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
    fn colors_are_read_with_their_alpha() {
        assert_eq!(parse_color("#89dcebff"), Some(Color(0x89dcebff)));
        for refused in ["89dcebff", "#89dceb", "#89dcebfff", "#89dcebfg", ""] {
            assert_eq!(parse_color(refused), None, "{refused}");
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
        let document = |name: &str| Document {
            name: name.into(),
            ..Document::default()
        };
        store.add_document("/new", &document("1.md"), "").unwrap();
        store.add_document("/new", &document("2.md"), "").unwrap();
        store.remove_document("/new", "1.md").unwrap();
        assert!(
            store
                .add_document("/unknown", &document("1.md"), "")
                .is_err()
        );
        assert_eq!(store.documents("/new").unwrap(), ["2.md".into()].into());
        store.set_status("/new", Status::Disabled).unwrap();
        assert!(store.documents("/new").unwrap().is_empty());
        assert!(store.set_status("/unknown", Status::Idle).is_err());
        let new_tags = ["new".into()];
        store.edit_item("/new", "New", &new_tags).unwrap();
        assert!(store.edit_item("/unknown", "New", &new_tags).is_err());

        items.insert(0, item);
        items[0].title = "New".into();
        items[0].tags = new_tags.to_vec();
        items[0].status = Status::Disabled;
        items[0].document_count = 0;
        items[0].mount_point = None;
        tags.push(tag);
        assert_eq!(store.load().unwrap(), (items, tags));
    }
}
