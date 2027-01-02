use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
};

use jiff::Timestamp;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    application::ports::{ChunksJob, Embedder, SavedChunk, Store},
    domain::{
        Action, ActionId, Color, Document, DocumentMatch, FailureReason, FileStamp, FileState,
        Formats, ItemRecord, Notification, NotificationId, NotificationKind, QueryId, Registered,
        SavedAction, SavedNotification, SavedQuery, Status, Tag, TraceEvent,
    },
};

const ITEMS: &[u8] = include_bytes!("../../mock/items.json");
const TAGS: &[u8] = include_bytes!("../../mock/tags.json");
const NOTIFICATIONS: &[u8] = include_bytes!("../../mock/notifications.json");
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
    parallel_embeds: Option<usize>,
    result_limit: Option<usize>,
    /// Starting with the first one, with the documents that each one found.
    queries: Vec<(SavedQuery, Vec<DocumentMatch>)>,
    query_batch_size: Option<usize>,
    quit_on_close: Option<bool>,
    formats: Option<Formats>,
    /// Starting with the first one.
    actions: Vec<SavedAction>,
    /// Starting with the first one.
    notifications: Vec<SavedNotification>,
    /// Starting with the first one.
    trace_events: Vec<TraceEvent>,
}

/// Each document, by name, with the approach of its embeddings.
type Documents = HashMap<String, (Document, String)>;

/// More would make it less likely that different words look the same.
const DIMENSIONS: usize = 512;

/// Makes embeddings that are similar if texts share words, without going online.
/// It knows nothing about what words mean.
pub struct MockEmbedder;

impl Embedder for MockEmbedder {
    fn approach(&self) -> &str {
        "mock"
    }

    fn embed(&self, _: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|text| count_words(text)).collect())
    }

    fn embed_query(&self, query: &str) -> io::Result<Vec<f32>> {
        Ok(count_words(query))
    }
}

/// How often each word is in `text`. Words are told apart by their hash.
fn count_words(text: &str) -> Vec<f32> {
    let mut counts = vec![0.0; DIMENSIONS];
    let words = text.split(|character: char| !character.is_alphanumeric());
    for word in words.filter(|word| !word.is_empty()) {
        let mut hasher = DefaultHasher::new();
        word.to_lowercase().hash(&mut hasher);
        counts[hasher.finish() as usize % DIMENSIONS] += 1.0;
    }
    counts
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

/// A notification in `mock/notifications.json`, which the Inbox starts with.
#[derive(Deserialize)]
struct MockNotification {
    kind: MockNotificationKind,
    /// Only for `processing_failed`.
    #[serde(default)]
    reason: Option<MockFailureReason>,
    message: String,
    created_at: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MockNotificationKind {
    Processed,
    ProcessingFailed,
    Searched,
    SearchFailed,
}

#[derive(Deserialize)]
#[serde(remote = "FailureReason", rename_all = "snake_case")]
enum MockFailureReasonDef {
    Scan,
    UnreadableDocuments,
    MissingDirectory,
    Embedder,
    Store,
}

#[derive(Deserialize)]
struct MockFailureReason(#[serde(with = "MockFailureReasonDef")] FailureReason);

impl MockNotification {
    fn kind(&self) -> NotificationKind {
        match (&self.kind, &self.reason) {
            (MockNotificationKind::Processed, None) => NotificationKind::Processed,
            (MockNotificationKind::ProcessingFailed, Some(reason)) => {
                NotificationKind::ProcessingFailed(reason.0)
            }
            (MockNotificationKind::Searched, None) => NotificationKind::Searched,
            (MockNotificationKind::SearchFailed, None) => NotificationKind::SearchFailed,
            _ => panic!("mock notifications have a reason only if processing failed"),
        }
    }
}

/// What the file at `path` is like now, unless it can't be read.
fn file_as_it_is(path: &Path) -> Option<FileState> {
    let seen_at = Timestamp::now();
    let metadata = fs::metadata(path).ok()?;
    let bytes = fs::read(path).ok()?;
    Some(FileState {
        stamp: FileStamp {
            size: metadata.len(),
            modified: Timestamp::try_from(metadata.modified().ok()?).ok()?,
        },
        hash: Sha256::digest(&bytes).to_vec(),
        seen_at,
    })
}

/// The notifications the Inbox starts with, numbered from 1.
fn mock_notifications() -> Vec<SavedNotification> {
    let mock: Vec<MockNotification> =
        serde_json::from_slice(NOTIFICATIONS).expect("mock notifications should be valid");
    let numbered = (1..).zip(mock);
    numbered
        .map(|(id, mock)| SavedNotification {
            id: NotificationId(id),
            notification: Notification {
                kind: mock.kind(),
                message: mock.message,
                action: None,
                created_at: mock.created_at,
            },
        })
        .collect()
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
            // They look registered, but without any chunks. Their files are as
            // they are now, so that they don't look modified.
            let names = mock.documents.into_iter();
            let without_chunks = names.map(|name| {
                let document = Document {
                    name: name.clone(),
                    file: file_as_it_is(&path.join(&name)),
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
            parallel_embeds: None,
            result_limit: None,
            queries: Vec::new(),
            query_batch_size: None,
            quit_on_close: None,
            formats: None,
            actions: Vec::new(),
            notifications: mock_notifications(),
            trace_events: Vec::new(),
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
            parallel_embeds: None,
            result_limit: None,
            queries: Vec::new(),
            query_batch_size: None,
            quit_on_close: None,
            formats: None,
            actions: Vec::new(),
            notifications: Vec::new(),
            trace_events: Vec::new(),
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

    fn add_item(&mut self, item: &ItemRecord, action: &Action) -> io::Result<ActionId> {
        self.items.insert(0, item.clone());
        self.add_action(action)
    }

    fn add_tag(&mut self, tag: &Tag, action: &Action) -> io::Result<ActionId> {
        self.tags.push(tag.clone());
        self.add_action(action)
    }

    fn edit_item(
        &mut self,
        path: &str,
        title: &str,
        tags: &[String],
        action: &Action,
    ) -> io::Result<ActionId> {
        let item = self.item_mut(path)?;
        item.title = title.to_owned();
        item.tags = tags.to_vec();
        self.add_action(action)
    }

    fn set_status(
        &mut self,
        path: &str,
        status: Status,
        action: Option<&Action>,
    ) -> io::Result<Option<ActionId>> {
        let item = self.item_mut(path)?;
        item.status = status;
        if status == Status::Disabled {
            item.document_count = 0;
            item.mount_point = None;
            self.documents.remove(path);
        }
        action.map(|action| self.add_action(action)).transpose()
    }

    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()> {
        self.item_mut(path)?.mount_point = mount_point.map(str::to_owned);
        Ok(())
    }

    fn documents(&mut self, path: &str) -> io::Result<HashMap<String, Registered>> {
        let documents = self.documents.get(path).into_iter().flatten();
        let registered = documents.map(|(name, (document, _))| {
            let registered = Registered {
                hash: document.hash.clone(),
                file: document.file.clone(),
                found_modified: None,
            };
            (name.clone(), registered)
        });
        Ok(registered.collect())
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

    fn replace_document(
        &mut self,
        path: &str,
        document: &Document,
        approach: &str,
    ) -> io::Result<()> {
        self.item_mut(path)?;
        self.remove_document(path, &document.name)?;
        self.add_document(path, document, approach)
    }

    fn rename_document(
        &mut self,
        path: &str,
        from: &str,
        to: &str,
        file: &FileState,
    ) -> io::Result<()> {
        let Some(documents) = self.documents.get_mut(path) else {
            return Ok(());
        };
        let Some((mut document, approach)) = documents.remove(from) else {
            return Ok(());
        };
        if documents.contains_key(to) {
            // Another instance has registered it already.
            self.item_mut(path)?.document_count = self.documents[path].len();
            return Ok(());
        }
        document.name = to.to_owned();
        document.file = Some(file.clone());
        documents.insert(to.to_owned(), (document, approach));
        Ok(())
    }

    fn confirm_files(&mut self, path: &str, files: &[(String, FileState)]) -> io::Result<()> {
        let Some(documents) = self.documents.get_mut(path) else {
            return Ok(());
        };
        for (name, file) in files {
            if let Some((document, _)) = documents.get_mut(name) {
                document.file = Some(file.clone());
            }
        }
        Ok(())
    }

    fn keep_documents(
        &mut self,
        path: &str,
        files: &[(String, FileState)],
        action: &Action,
    ) -> io::Result<ActionId> {
        self.confirm_files(path, files)?;
        self.add_action(action)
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

    fn parallel_embeds(&mut self) -> io::Result<Option<usize>> {
        Ok(self.parallel_embeds)
    }

    fn set_parallel_embeds(&mut self, limit: usize) -> io::Result<()> {
        self.parallel_embeds = Some(limit);
        Ok(())
    }

    fn result_limit(&mut self) -> io::Result<Option<usize>> {
        Ok(self.result_limit)
    }

    fn set_result_limit(&mut self, limit: usize) -> io::Result<()> {
        self.result_limit = Some(limit);
        Ok(())
    }

    fn add_query(
        &mut self,
        text: &str,
        created_at: Timestamp,
        found: &[DocumentMatch],
    ) -> io::Result<QueryId> {
        for document in found {
            self.item_mut(&document.directory)?;
        }
        let last = self.queries.last().map_or(0, |(query, _)| query.id.0);
        let query = SavedQuery {
            id: QueryId(last + 1),
            text: text.to_owned(),
            created_at,
            document_count: found.len(),
        };
        let id = query.id;
        self.queries.push((query, found.to_vec()));
        Ok(id)
    }

    fn queries(&mut self, before: Option<QueryId>, limit: usize) -> io::Result<Vec<SavedQuery>> {
        let queries = self.queries.iter().rev().map(|(query, _)| query);
        let older = queries.filter(|query| before.is_none_or(|before| query.id < before));
        Ok(older.take(limit).cloned().collect())
    }

    fn query_documents(&mut self, id: QueryId) -> io::Result<Vec<DocumentMatch>> {
        let query = self.queries.iter().find(|(query, _)| query.id == id);
        Ok(query.map(|(_, found)| found.clone()).unwrap_or_default())
    }

    fn query_batch_size(&mut self) -> io::Result<Option<usize>> {
        Ok(self.query_batch_size)
    }

    fn set_query_batch_size(&mut self, size: usize) -> io::Result<()> {
        self.query_batch_size = Some(size);
        Ok(())
    }

    fn quit_on_close(&mut self) -> io::Result<Option<bool>> {
        Ok(self.quit_on_close)
    }

    fn set_quit_on_close(&mut self, quit: bool) -> io::Result<()> {
        self.quit_on_close = Some(quit);
        Ok(())
    }

    fn formats(&mut self) -> io::Result<Option<Formats>> {
        Ok(self.formats)
    }

    fn set_formats(&mut self, formats: Formats) -> io::Result<()> {
        self.formats = Some(formats);
        Ok(())
    }

    fn add_action(&mut self, action: &Action) -> io::Result<ActionId> {
        let last = self.actions.last().map_or(0, |saved| saved.id.0);
        let id = ActionId(last + 1);
        self.actions.push(SavedAction {
            id,
            action: action.clone(),
        });
        Ok(id)
    }

    fn actions(&mut self, before: Option<ActionId>, limit: usize) -> io::Result<Vec<SavedAction>> {
        let actions = self.actions.iter().rev();
        let older = actions.filter(|saved| before.is_none_or(|before| saved.id < before));
        Ok(older.take(limit).cloned().collect())
    }

    /// Like SQLite, gives the next id after the last one. If the newest
    /// notification was deleted, its id is given again.
    fn add_notification(&mut self, notification: &Notification) -> io::Result<NotificationId> {
        // SQLite has a foreign key for this.
        let unknown = |action| !self.actions.iter().any(|saved| saved.id == action);
        if notification.action.is_some_and(unknown) {
            return Err(io::Error::other(
                "the action of the notification doesn't exist",
            ));
        }
        let last = self.notifications.last().map_or(0, |saved| saved.id.0);
        let id = NotificationId(last + 1);
        self.notifications.push(SavedNotification {
            id,
            notification: notification.clone(),
        });
        Ok(id)
    }

    fn notifications(
        &mut self,
        before: Option<NotificationId>,
        limit: usize,
    ) -> io::Result<Vec<SavedNotification>> {
        let notifications = self.notifications.iter().rev();
        let older = notifications.filter(|saved| before.is_none_or(|before| saved.id < before));
        Ok(older.take(limit).cloned().collect())
    }

    fn remove_notification(&mut self, id: NotificationId) -> io::Result<()> {
        self.notifications.retain(|saved| saved.id != id);
        Ok(())
    }

    fn count_notifications(&mut self) -> io::Result<usize> {
        Ok(self.notifications.len())
    }

    fn add_trace_events(&mut self, events: &[TraceEvent]) -> io::Result<()> {
        // SQLite has a foreign key for this, and adds none if one fails.
        let known = |event: &TraceEvent| self.actions.iter().any(|saved| saved.id == event.action);
        if !events.iter().all(known) {
            return Err(io::Error::other("the action of a step doesn't exist"));
        }
        self.trace_events.extend_from_slice(events);
        Ok(())
    }

    fn trace_events(&mut self, action: ActionId) -> io::Result<Vec<TraceEvent>> {
        let events = self.trace_events.iter();
        let of_action = events.filter(|event| event.action == action);
        Ok(of_action.cloned().collect())
    }

    fn chunks_job(&self, approach: &str) -> ChunksJob {
        let documents = self.documents.clone();
        let approach = approach.to_owned();
        Box::new(move |add| {
            for (path, documents) in &documents {
                for (document, made_with) in documents.values() {
                    if *made_with != approach {
                        continue;
                    }
                    for chunk in &document.chunks {
                        add(SavedChunk {
                            path,
                            name: &document.name,
                            embedding: &chunk.embedding,
                        });
                    }
                }
            }
            Ok(())
        })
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
    fn the_inbox_starts_with_the_mock_notifications_newest_first() {
        let mut store = MockStore::new();
        let saved = store.notifications(None, 10).unwrap();
        let kinds: Vec<_> = saved.iter().map(|saved| saved.notification.kind).collect();
        assert_eq!(
            kinds,
            [
                NotificationKind::Searched,
                NotificationKind::ProcessingFailed(FailureReason::Embedder),
                NotificationKind::Processed,
            ]
        );
        assert_eq!(store.count_notifications().unwrap(), saved.len());
        let next = store.add_notification(&Notification::example()).unwrap();
        assert_eq!(next, NotificationId(saved.len() as i64 + 1));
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
        store.add_item(&item, &Action::example()).unwrap();
        store.add_tag(&tag, &Action::example()).unwrap();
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
        let names = store.documents("/new").unwrap().into_keys();
        assert_eq!(names.collect::<Vec<_>>(), ["2.md"]);
        store.set_status("/new", Status::Disabled, None).unwrap();
        assert!(store.documents("/new").unwrap().is_empty());
        assert!(store.set_status("/unknown", Status::Idle, None).is_err());
        let new_tags = ["new".into()];
        store
            .edit_item("/new", "New", &new_tags, &Action::example())
            .unwrap();
        assert!(
            store
                .edit_item("/unknown", "New", &new_tags, &Action::example())
                .is_err()
        );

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
