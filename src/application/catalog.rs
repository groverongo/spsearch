use std::{
    collections::{HashMap, VecDeque},
    fmt::Display,
    io,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use jiff::Timestamp;

use super::{
    ports::{DocumentSource, Embedder, Store},
    trace::Tracer,
};
use crate::domain::{
    ACTION_BATCH_SIZE, Action, ActionId, ActionKind, Changes, Chunk, Color, Contents,
    DEFAULT_PARALLEL_EMBEDS, DEFAULT_QUERY_BATCH_SIZE, DEFAULT_RESULT_LIMIT, Document,
    DocumentMatch, Event, FailureReason, FileState, Format, Formats, Hashing, ItemRecord,
    NOTIFICATION_BATCH_SIZE, Notification, NotificationId, Outcome, PARALLEL_EMBEDS,
    QUERY_BATCH_SIZES, QueryId, RESULT_LIMITS, Ranking, ReadError, Registered, Renamed,
    SavedAction, SavedNotification, SavedQuery, Scan, ScanError, Status, Tag, Trace, TraceStep,
    check_details, check_query, simplified_path, split,
};

/// All items, and all tags they can have.
///
/// Errors are messages for the user. Changes that fail aren't made, but failed
/// scans and processing leave a [`Check`], unlock the item and keep the documents
/// saved until then.
pub struct Catalog {
    items: Vec<Rc<ItemRecord>>,
    tags: Vec<Tag>,
    /// What the last scan of each item found, by path. Disabled items and those
    /// that haven't been scanned yet have none.
    checks: HashMap<String, Check>,
    /// The documents whose files changed, with what they're like now, as the
    /// last scan of each item found them, by path. The user may keep them as
    /// they are rather than process them.
    modified: HashMap<String, Vec<(String, FileState)>>,
    /// The items being processed, by path, which can't be changed meanwhile.
    /// Only the documents already registered are saved, so if the app closes,
    /// the items are idle again and the next scan finds what is left to do.
    processing: HashMap<String, Processing>,
    /// How many documents the items that stopped being processed had, since
    /// nothing was. They count as done, so that progress doesn't go back when
    /// one of several items finishes.
    processed_in_batch: usize,
    store: Box<dyn Store>,
    source: Arc<dyn DocumentSource>,
    embedder: Arc<dyn Embedder>,
    /// The key itself is only kept by the store and the embedder.
    has_api_key: bool,
    /// How many embedding calls can run at the same time.
    parallel_embeds: usize,
    /// How many documents searches return.
    result_limit: usize,
    /// The past queries loaded so far, starting with the last one.
    history: Vec<Rc<SavedQuery>>,
    /// Whether the store may have older ones.
    has_more_history: bool,
    /// How many of them are loaded at a time.
    query_batch_size: usize,
    /// What the user did, as far as it's loaded, starting with the last action.
    actions: Vec<Rc<SavedAction>>,
    /// Whether the store may have older ones.
    has_more_actions: bool,
    /// The notifications in the Inbox, as far as they're loaded, starting with
    /// the last one.
    notifications: Vec<Rc<SavedNotification>>,
    /// Whether the store may have older ones.
    has_more_notifications: bool,
    /// How many notifications the Inbox has, loaded or not, if that's known.
    notification_count: Option<usize>,
    /// Notifications added since [`Self::take_new_notifications`] was last
    /// called, starting with the first one.
    new_notifications: Vec<Rc<SavedNotification>>,
    /// Whether closing the window quits the app instead of keeping it running.
    quit_on_close: bool,
    /// Which formats new documents are registered in.
    formats: Formats,
    /// The steps of processing and searches, by the action that started them.
    tracer: Tracer,
}

/// What is needed to add an item.
pub struct NewItem {
    pub title: String,
    pub path: String,
    pub tags: Vec<String>,
    pub created_at: Timestamp,
}

pub type Check = Result<Pending, CheckError>;

/// Why it isn't known how an item's documents differ from the registered ones.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckError {
    /// The directory couldn't be scanned.
    Scan(ScanError),
    /// The directory was scanned, but the store failed. This is a message for
    /// the user.
    Store(String),
}

/// How much an item's documents on disk differ from the registered ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pending {
    /// Documents that aren't registered.
    pub new: usize,
    /// Registered documents that are no longer on disk.
    pub deleted: usize,
    /// Registered documents whose files changed.
    pub modified: usize,
    /// Registered documents whose files were moved or renamed as they were.
    pub renamed: usize,
    /// Files and folders that couldn't be read, so they aren't in the others.
    pub unreadable: usize,
}

#[derive(Default)]
struct Processing {
    remaining: VecDeque<Change>,
    /// How many documents there were to register, update, rename or remove at
    /// the start.
    total: usize,
    /// Why some documents couldn't be read. They're left for the next time.
    skipped: Vec<String>,
    /// The action of the user who started it, which notifications refer to.
    action: Option<ActionId>,
}

impl Processing {
    /// How many documents were registered, updated, renamed or removed, leaving
    /// out those that were skipped, as they're left for the next time.
    fn done(&self) -> usize {
        self.total
            .saturating_sub(self.remaining.len())
            .saturating_sub(self.skipped.len())
    }

    /// A message about the skipped documents of the item called `title`, if
    /// there are any.
    fn describe_skipped(&self, title: &str) -> Option<String> {
        match self.skipped.as_slice() {
            [] => None,
            [skipped] => Some(format!("Couldn't read a document of {title}: {skipped}")),
            [first, ..] => Some(format!(
                "Couldn't read {} documents of {title}, such as {first}",
                self.skipped.len()
            )),
        }
    }
}

/// What processing an item takes next.
pub enum Step {
    /// Run this on another thread, as it may take long, and pass its result to
    /// [`Catalog::finish_document`].
    Embed(EmbedJob),
    /// A change was saved, and there may be more to do.
    Continue,
    /// The item is enabled and unlocked.
    Done,
}

/// Returns the embedding of a query, or a message for the user.
pub type QueryJob = Box<dyn FnOnce() -> Result<Vec<f32>, String> + Send>;

/// Compares a query with all chunks, or returns a message for the user.
pub type RankingJob = Box<dyn FnOnce() -> Result<Ranking, String> + Send>;

pub type EmbedJob = Box<dyn FnOnce() -> Result<Embedded, EmbedError> + Send>;

/// What an [`EmbedJob`] made of a document.
#[derive(Debug)]
pub enum Embedded {
    Document(Document),
    /// The document was registered, and its text is the same as that which its
    /// chunks were made from, so only its file, as it is now, is new.
    Unchanged(FileState),
}

/// Why a document has no chunks.
#[derive(Debug)]
pub enum EmbedError {
    Read(ReadError),
    /// This is a message for the user.
    Embedder(String),
}

enum Change {
    Add(String),
    /// A registered document whose file changed. `hash` is that of the contents
    /// its chunks were made from.
    Update {
        name: String,
        hash: Vec<u8>,
    },
    Rename(Renamed),
    Remove(String),
}

impl Catalog {
    pub fn load(
        mut store: impl Store + 'static,
        source: impl DocumentSource + 'static,
        embedder: impl Embedder + 'static,
    ) -> io::Result<Self> {
        let (items, tags) = store.load()?;
        let api_key = store.api_key()?;
        embedder.set_api_key(api_key.as_deref());
        let parallel_embeds = store.parallel_embeds()?;
        let parallel_embeds = parallel_embeds
            .filter(|limit| PARALLEL_EMBEDS.contains(limit))
            .unwrap_or(DEFAULT_PARALLEL_EMBEDS);
        embedder.set_parallel_embeds(parallel_embeds);
        let result_limit = store.result_limit()?;
        let result_limit = result_limit.filter(|limit| RESULT_LIMITS.contains(limit));
        let query_batch_size = store.query_batch_size()?;
        let query_batch_size = query_batch_size.filter(|size| QUERY_BATCH_SIZES.contains(size));
        let quit_on_close = store.quit_on_close()?.unwrap_or(false);
        let formats = store.formats()?.unwrap_or_default();
        // The Inbox works without it, so this isn't a reason not to start.
        let notification_count = store.count_notifications().ok();
        Ok(Self {
            items: items.into_iter().map(Rc::new).collect(),
            tags,
            checks: HashMap::new(),
            modified: HashMap::new(),
            processing: HashMap::new(),
            processed_in_batch: 0,
            store: Box::new(store),
            source: Arc::new(source),
            embedder: Arc::new(embedder),
            has_api_key: api_key.is_some(),
            parallel_embeds,
            result_limit: result_limit.unwrap_or(DEFAULT_RESULT_LIMIT),
            history: Vec::new(),
            has_more_history: true,
            query_batch_size: query_batch_size.unwrap_or(DEFAULT_QUERY_BATCH_SIZE),
            actions: Vec::new(),
            has_more_actions: true,
            notifications: Vec::new(),
            has_more_notifications: true,
            notification_count,
            new_notifications: Vec::new(),
            quit_on_close,
            formats,
            tracer: Tracer::default(),
        })
    }

    pub fn items(&self) -> &[Rc<ItemRecord>] {
        &self.items
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    /// Whether the user saved a key for the embedder.
    pub fn has_api_key(&self) -> bool {
        self.has_api_key
    }

    /// Saves a key for the embedder, which is used from the next document on. It
    /// isn't known whether the key works until then.
    pub fn set_api_key(&mut self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("Enter an API key".into());
        }
        // Others can't be sent, and are most likely a mistake when copying.
        if !key.chars().all(|character| character.is_ascii_graphic()) {
            return Err("API keys can't contain spaces or special characters".into());
        }
        self.store
            .set_api_key(Some(key))
            .map_err(|error| format!("Couldn't save the API key: {error}"))?;
        self.embedder.set_api_key(Some(key));
        self.has_api_key = true;
        Ok(())
    }

    pub fn remove_api_key(&mut self) -> Result<(), String> {
        self.store
            .set_api_key(None)
            .map_err(|error| format!("Couldn't remove the API key: {error}"))?;
        self.embedder.set_api_key(None);
        self.has_api_key = false;
        Ok(())
    }

    /// How many embedding calls can run at the same time.
    pub fn parallel_embeds(&self) -> usize {
        self.parallel_embeds
    }

    /// Saves how many embedding calls can run at the same time, from now on.
    /// `limit` is what the user entered.
    pub fn set_parallel_embeds(&mut self, limit: &str) -> Result<(), String> {
        let limit = check_number(limit, PARALLEL_EMBEDS)?;
        self.store
            .set_parallel_embeds(limit)
            .map_err(|error| format!("Couldn't save the number of parallel calls: {error}"))?;
        self.embedder.set_parallel_embeds(limit);
        self.parallel_embeds = limit;
        Ok(())
    }

    /// How many documents searches should return.
    pub fn result_limit(&self) -> usize {
        self.result_limit
    }

    /// Saves how many documents searches should return, from the next one on.
    /// `limit` is what the user entered.
    pub fn set_result_limit(&mut self, limit: &str) -> Result<(), String> {
        let limit = check_number(limit, RESULT_LIMITS)?;
        self.store
            .set_result_limit(limit)
            .map_err(|error| format!("Couldn't save the number of documents: {error}"))?;
        self.result_limit = limit;
        Ok(())
    }

    /// Whether closing the window quits the app instead of keeping it running.
    pub fn quit_on_close(&self) -> bool {
        self.quit_on_close
    }

    /// Saves whether closing the window quits the app.
    pub fn set_quit_on_close(&mut self, quit: bool) -> Result<(), String> {
        self.store
            .set_quit_on_close(quit)
            .map_err(|error| format!("Couldn't save the window close behavior: {error}"))?;
        self.quit_on_close = quit;
        Ok(())
    }

    /// Which formats new documents are registered in.
    pub fn formats(&self) -> Formats {
        self.formats
    }

    /// Saves whether new documents of `format` are registered. Documents that
    /// were registered before are kept either way.
    ///
    /// Items are checked again, as what counts as new has changed. Those being
    /// processed keep what they planned, and their check, until they're done.
    pub fn set_format(&mut self, format: Format, allowed: bool) -> Result<(), String> {
        let formats = self.formats.with(format, allowed);
        if formats == self.formats {
            return Ok(());
        }
        self.store
            .set_formats(formats)
            .map_err(|error| format!("Couldn't save the document formats: {error}"))?;
        self.formats = formats;
        let processing = &self.processing;
        self.checks.retain(|path, _| processing.contains_key(path));
        self.modified
            .retain(|path, _| processing.contains_key(path));
        Ok(())
    }

    /// Prepares the first step of a search, to run on another thread: to embed
    /// the `query`. Fails if there is no use in searching.
    pub fn query_job(&self, query: &str) -> Result<QueryJob, String> {
        let query = check_query(query)?.to_owned();
        if self.items.iter().all(|item| item.document_count == 0) {
            return Err(
                "There are no documents to search yet. Process a directory in Manage".into(),
            );
        }
        let embedder = Arc::clone(&self.embedder);
        Ok(Box::new(move || {
            embedder
                .embed_query(&query)
                .map_err(|error| format!("Couldn't analyze your request: {error}"))
        }))
    }

    /// Prepares the second step of a search, to run on another thread: to compare
    /// the `embedding` of the query with all chunks. What's left is
    /// [`Ranking::select`].
    pub fn ranking_job(&self, embedding: Vec<f32>) -> RankingJob {
        let read_chunks = self.store.chunks_job(self.embedder.approach());
        Box::new(move || {
            let mut ranking = Ranking::new(embedding);
            read_chunks(&mut |chunk| ranking.add_chunk(chunk.path, chunk.name, chunk.embedding))
                .map_err(|error| format!("Couldn't search your documents: {error}"))?;
            Ok(ranking)
        })
    }

    /// The past queries loaded so far, starting with the last one. New ones are
    /// added at the start, and [`Self::load_history`] adds older ones at the end.
    pub fn history(&self) -> &[Rc<SavedQuery>] {
        &self.history
    }

    /// Whether [`Self::load_history`] may find older queries.
    pub fn has_more_history(&self) -> bool {
        self.has_more_history
    }

    /// Loads the next few past queries.
    pub fn load_history(&mut self) -> Result<(), String> {
        let last = self.history.last().map(|query| query.id);
        let older = self
            .store
            .queries(last, self.query_batch_size)
            .map_err(|error| format!("Couldn't load the history: {error}"))?;
        self.has_more_history = older.len() == self.query_batch_size;
        self.history.extend(older.into_iter().map(Rc::new));
        Ok(())
    }

    /// Saves a finished search in the history, and tells about it in the Inbox.
    /// The query was sent at `created_at`, as `action` in the audit.
    pub fn record_query(
        &mut self,
        text: &str,
        created_at: Timestamp,
        found: &[DocumentMatch],
        action: Option<ActionId>,
    ) -> Result<(), String> {
        let saved = self
            .store
            .add_query(text, created_at, found)
            .map_err(|error| format!("Couldn't save your request in the history: {error}"));
        if let Ok(id) = saved {
            let query = SavedQuery {
                id,
                text: text.to_owned(),
                created_at,
                document_count: found.len(),
            };
            self.history.insert(0, Rc::new(query));
        }
        let found = found.len();
        self.trace_step(action, TraceStep::Selected { documents: found });
        let notified = self.notify(Event::Searched { text, found }, action);
        both(saved.map(drop), notified)
    }

    /// Tells in the Inbox that the search for `text`, sent as `action`, failed
    /// with `error`. Cancelled searches aren't failures.
    pub fn record_search_failure(
        &mut self,
        text: &str,
        action: Option<ActionId>,
        error: &str,
    ) -> Result<(), String> {
        self.trace_step(action, TraceStep::SearchFailed { error });
        self.notify(Event::SearchFailed { text, error }, action)
    }

    /// Keeps in the trace of the search sent as `action` that the query has an
    /// embedding.
    pub fn search_analyzed(&mut self, action: Option<ActionId>) {
        self.trace_step(action, TraceStep::QueryAnalyzed);
    }

    /// Keeps in the trace of the search sent as `action` that the query was
    /// compared with all chunks.
    pub fn search_compared(&mut self, action: Option<ActionId>) {
        self.trace_step(action, TraceStep::Compared);
    }

    /// Keeps that the user cancelled the search sent as `action`, unless it
    /// ended already.
    pub fn cancel_search(&mut self, action: Option<ActionId>) {
        let running = |action| self.tracer.outcome(action) == Some(Outcome::Running);
        if action.is_some_and(running) {
            self.trace_step(action, TraceStep::Cancelled);
        }
    }

    /// The steps known of the job that followed `action`, if its trace is
    /// loaded. Those of jobs started since the app started always are.
    pub fn trace(&self, action: ActionId) -> Option<&Trace> {
        self.tracer.trace(action)
    }

    /// How the job that followed `action` went, if its trace is loaded.
    pub fn trace_outcome(&self, action: ActionId) -> Option<Outcome> {
        self.tracer.outcome(action)
    }

    /// Loads the steps of the job that followed `action`, unless they're
    /// loaded already.
    pub fn load_trace(&mut self, action: ActionId) -> Result<(), String> {
        self.tracer.load(self.store.as_mut(), action)
    }

    /// Why the last steps of jobs couldn't be saved, if they couldn't.
    pub fn trace_save_error(&self) -> Option<&str> {
        self.tracer.save_error()
    }

    /// Adds `step` to the trace of the job that followed `action`, if that
    /// action was saved. Failing to save it doesn't stop the job.
    fn trace_step(&mut self, action: Option<ActionId>, step: TraceStep) {
        if let Some(action) = action {
            self.tracer.record(self.store.as_mut(), action, step);
        }
    }

    /// The documents that a past query found, as they were then.
    pub fn query_documents(&mut self, id: QueryId) -> Result<Vec<DocumentMatch>, String> {
        self.store
            .query_documents(id)
            .map_err(|error| format!("Couldn't load what this request found: {error}"))
    }

    /// How many past queries are loaded at a time.
    pub fn query_batch_size(&self) -> usize {
        self.query_batch_size
    }

    /// Saves how many past queries to load at a time, from the next time on.
    /// `size` is what the user entered.
    pub fn set_query_batch_size(&mut self, size: &str) -> Result<(), String> {
        let size = check_number(size, QUERY_BATCH_SIZES)?;
        self.store
            .set_query_batch_size(size)
            .map_err(|error| format!("Couldn't save the number of queries: {error}"))?;
        self.query_batch_size = size;
        Ok(())
    }

    /// What the user did, as far as it's loaded, starting with the last action. New
    /// ones are added at the start, and [`Self::load_actions`] adds older ones at
    /// the end.
    pub fn actions(&self) -> &[Rc<SavedAction>] {
        &self.actions
    }

    /// Whether [`Self::load_actions`] may find older actions.
    pub fn has_more_actions(&self) -> bool {
        self.has_more_actions
    }

    /// Loads the next few past actions.
    pub fn load_actions(&mut self) -> Result<(), String> {
        let last = self.actions.last().map(|saved| saved.id);
        let older = self
            .store
            .actions(last, ACTION_BATCH_SIZE)
            .map_err(|error| format!("Couldn't load what you did: {error}"))?;
        self.has_more_actions = older.len() == ACTION_BATCH_SIZE;
        self.actions.extend(older.into_iter().map(Rc::new));
        Ok(())
    }

    /// Keeps that the user sent a query at `created_at`, even if the search fails
    /// or is cancelled later. [`Self::record_query`] saves what it finds, and
    /// refers to the returned action.
    pub fn record_search(&mut self, text: &str, created_at: Timestamp) -> Result<ActionId, String> {
        let action = self
            .record_action(Action {
                kind: ActionKind::Ask,
                name: text.to_owned(),
                path: None,
                created_at,
            })
            .map_err(|error| format!("Couldn't save your request in the audit: {error}"))?;
        self.trace_step(Some(action), TraceStep::QuerySent { text });
        Ok(action)
    }

    /// Saves an action that changes nothing else in the store.
    fn record_action(&mut self, action: Action) -> io::Result<ActionId> {
        let id = self.store.add_action(&action)?;
        self.show_action(id, action);
        Ok(id)
    }

    /// The notifications in the Inbox, as far as they're loaded, starting with the
    /// last one. New ones are added at the start, and
    /// [`Self::load_notifications`] adds older ones at the end.
    pub fn notifications(&self) -> &[Rc<SavedNotification>] {
        &self.notifications
    }

    /// Whether [`Self::load_notifications`] may find older notifications.
    pub fn has_more_notifications(&self) -> bool {
        self.has_more_notifications
    }

    /// Loads the next few notifications.
    pub fn load_notifications(&mut self) -> Result<(), String> {
        let last = self.notifications.last().map(|saved| saved.id);
        let older = self
            .store
            .notifications(last, NOTIFICATION_BATCH_SIZE)
            .map_err(|error| format!("Couldn't load your inbox: {error}"))?;
        self.has_more_notifications = older.len() == NOTIFICATION_BATCH_SIZE;
        self.notifications.extend(older.into_iter().map(Rc::new));
        if !self.has_more_notifications {
            // All are loaded, so they're all there are.
            self.notification_count = Some(self.notifications.len());
        }
        Ok(())
    }

    /// How many notifications the Inbox has, loaded or not, if that's known.
    pub fn notification_count(&self) -> Option<usize> {
        self.notification_count
    }

    /// The notifications added since the last call, starting with the first
    /// one, to tell the desktop about them.
    pub fn take_new_notifications(&mut self) -> Vec<Rc<SavedNotification>> {
        std::mem::take(&mut self.new_notifications)
    }

    /// Removes the notification with this `id` from the Inbox for good.
    pub fn dismiss_notification(&mut self, id: NotificationId) -> Result<(), String> {
        self.store
            .remove_notification(id)
            .map_err(|error| format!("Couldn't dismiss this notification: {error}"))?;
        let loaded = self.notifications.len();
        self.notifications.retain(|saved| saved.id != id);
        self.new_notifications.retain(|saved| saved.id != id);
        // Only loaded notifications are known to have been there.
        if self.notifications.len() < loaded
            && let Some(count) = &mut self.notification_count
        {
            *count = count.saturating_sub(1);
        }
        Ok(())
    }

    /// Saves a notification about `event`, which followed `action`, and adds it
    /// to those loaded.
    fn notify(&mut self, event: Event, action: Option<ActionId>) -> Result<(), String> {
        let notification = Notification::from_event(event, action, Timestamp::now());
        let id = self
            .store
            .add_notification(&notification)
            .map_err(|error| format!("Couldn't add this to your inbox: {error}"))?;
        let saved = Rc::new(SavedNotification { id, notification });
        self.notifications.insert(0, Rc::clone(&saved));
        self.new_notifications.push(saved);
        if let Some(count) = &mut self.notification_count {
            *count += 1;
        }
        Ok(())
    }

    /// Tells in the Inbox that processing failed with the message `error`, and
    /// returns that message, with why the notification failed, if it did.
    fn notify_failure(
        &mut self,
        action: Option<ActionId>,
        reason: FailureReason,
        error: String,
    ) -> String {
        let step = TraceStep::Failed {
            reason,
            message: &error,
        };
        self.trace_step(action, step);
        let event = Event::ProcessingFailed {
            reason,
            message: &error,
        };
        match self.notify(event, action) {
            Ok(()) => error,
            Err(notify_error) => format!("{error}. {notify_error}"),
        }
    }

    /// Adds an action that was just saved to those loaded.
    fn show_action(&mut self, id: ActionId, action: Action) {
        self.actions.insert(0, Rc::new(SavedAction { id, action }));
    }

    /// The color of the tag called `name`, if there is one.
    pub fn tag_color(&self, name: &str) -> Option<Color> {
        let tag = self.tags.iter().find(|tag| tag.name == name);
        tag.map(|tag| tag.color)
    }

    pub fn item(&self, path: &str) -> Option<&Rc<ItemRecord>> {
        self.items.iter().find(|item| item.path == path)
    }

    /// Adds an item before the others, if its directory can be read. It starts out
    /// idle, until it's scanned.
    pub fn create_item(&mut self, new: NewItem) -> Result<(), String> {
        self.add_item(ItemRecord {
            title: new.title,
            path: new.path,
            tags: new.tags,
            created_at: new.created_at,
            status: Status::Idle,
            document_count: 0,
            mount_point: None,
        })
    }

    /// Its path is saved in its simplest form.
    fn add_item(&mut self, mut item: ItemRecord) -> Result<(), String> {
        self.check_new_item(&item)?;
        // Paths can't be corrected later, so refuse wrong ones.
        self.source
            .check_directory(Path::new(&item.path), None)
            .map_err(|error| error.to_string())?;
        item.path = simplified_path(&item.path);
        let action = Action {
            created_at: item.created_at,
            ..item_action(ActionKind::CreateItem, &item)
        };
        let id = self
            .store
            .add_item(&item, &action)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        self.items.insert(0, Rc::new(item));
        self.show_action(id, action);
        Ok(())
    }

    /// Checks whether `item` can be added, other than whether its directory
    /// exists.
    fn check_new_item(&self, item: &ItemRecord) -> Result<(), String> {
        check_details(&item.title, &item.tags)?;
        if item.path.is_empty() {
            return Err("Enter a directory path".into());
        }
        let path = Path::new(&item.path);
        if !path.is_absolute() {
            return Err("Enter the full path of the directory".into());
        }
        // Disabled items count too, so enabling one can't cause a duplicate.
        // Comparing them as paths also finds those saved before paths were
        // simplified.
        let same_path = |other: &&Rc<ItemRecord>| Path::new(&other.path) == path;
        if let Some(other) = self.items.iter().find(same_path) {
            return Err(match other.status {
                Status::Enabled | Status::Idle => "This directory has already been added",
                Status::Disabled => {
                    "This directory is disabled. Re-enable it instead of adding it again"
                }
            }
            .into());
        }
        Ok(())
    }

    pub fn is_processing(&self, path: &str) -> bool {
        self.processing.contains_key(path)
    }

    /// Whether any item is currently being processed.
    pub fn is_any_processing(&self) -> bool {
        !self.processing.is_empty()
    }

    /// How much of the documents to process is done, in percent, counting the
    /// items that finished since processing started, or `None` when nothing is
    /// being processed. It doesn't go back while items finish.
    pub fn processing_progress(&self) -> Option<u8> {
        const PERCENT: usize = 100;
        if self.processing.is_empty() {
            return None;
        }
        let active = self.processing.values();
        let total = self.processed_in_batch + active.clone().map(|p| p.total).sum::<usize>();
        if total == 0 {
            return Some(0);
        }
        let remaining: usize = active.map(|p| p.remaining.len()).sum();
        let done = total.saturating_sub(remaining);
        Some(u8::try_from(done * PERCENT / total).unwrap_or(u8::MAX))
    }

    /// Unlocks every item being processed, keeping documents already saved,
    /// and returns their paths.
    pub fn interrupt_processing(&mut self) -> Vec<String> {
        self.processed_in_batch = 0;
        let interrupted: Vec<_> = self.processing.drain().collect();
        interrupted
            .into_iter()
            .map(|(path, processing)| {
                let step = TraceStep::Interrupted {
                    done: processing.done(),
                    total: processing.total,
                };
                self.trace_step(processing.action, step);
                path
            })
            .collect()
    }

    /// Unlocks the item at `path` and returns how far it got.
    fn end_processing(&mut self, path: &str) -> Processing {
        let processing = self.processing.remove(path).unwrap_or_default();
        self.processed_in_batch = if self.processing.is_empty() {
            0
        } else {
            self.processed_in_batch + processing.total
        };
        processing
    }

    /// What the last scan of the item at `path` found, if there was one. What has
    /// been processed since is taken off.
    pub fn check(&self, path: &str) -> Option<&Check> {
        self.checks.get(path)
    }

    /// The names of the documents of the item at `path` whose files changed, as
    /// far as the last scan found, less those processed since.
    pub fn modified_documents(&self, path: &str) -> Vec<&str> {
        let modified = self.modified.get(path).into_iter().flatten();
        modified.map(|(name, _)| name.as_str()).collect()
    }

    /// Keeps the documents called `names` of the item at `path`, whose files
    /// changed, as they are: they aren't processed again until their files
    /// change once more. The item is scanned again, which tells whether anything
    /// is left to do.
    pub fn keep_documents(&mut self, path: &str, names: &[String]) -> Result<(), String> {
        self.check_unlocked(path)?;
        if names.is_empty() {
            return Ok(());
        }
        let modified = self.modified.get(path).into_iter().flatten();
        let files: Vec<_> = modified
            .filter(|(name, _)| names.contains(name))
            .cloned()
            .collect();
        if files.len() != names.len() {
            return Err("These documents have changed since they were checked. Try again".into());
        }
        let item = find_item(&mut self.items, path)?;
        let action = item_action(ActionKind::KeepDocuments, item);
        let title = item.title.clone();
        let id = self
            .store
            .keep_documents(path, &files, &action)
            .map_err(|error| format!("Couldn't keep the documents of {title}: {error}"))?;
        self.show_action(id, action);
        self.checks.remove(path);
        self.modified.remove(path);
        Ok(())
    }

    /// Whether scanning the item at `path` is of use now.
    pub fn can_be_scanned(&self, path: &str) -> bool {
        let is_disabled = |item: &Rc<ItemRecord>| item.status == Status::Disabled;
        !self.is_processing(path) && self.item(path).is_some_and(|item| !is_disabled(item))
    }

    /// Prepares a scan of the item at `path`, to run on another thread. It also
    /// hashes the files that may have changed since they were registered, and
    /// those that may be registered ones moved or renamed. Files that can't be
    /// hashed are unreadable.
    pub fn scan_job(
        &mut self,
        path: &str,
    ) -> impl FnOnce() -> Result<Scan, ScanError> + Send + use<> {
        // If this fails, nothing is hashed, and comparing tells about it.
        let registered = registered(self.store.as_mut(), &self.modified, path);
        let registered = registered.unwrap_or_default();
        let formats = self.formats;
        self.source_job(path, move |source, path, mount_point| {
            let mut scan = source.scan(path, mount_point)?;
            for (name, hashing) in scan.to_hash(&registered, formats) {
                let hashed = match hashing {
                    Hashing::File => source
                        .hash_file(path, mount_point, &name)
                        .map(|hash| (hash, None)),
                    // Only reading it tells what the hash of its contents is.
                    Hashing::Contents => source
                        .read_document(path, mount_point, &name)
                        .map(|contents| (contents.file.hash, Some(contents.hash))),
                };
                match hashed {
                    Ok((hash, content_hash)) => {
                        if let Some(content_hash) = content_hash {
                            scan.content_hashes.insert(name.clone(), content_hash);
                        }
                        scan.hashes.insert(name, hash);
                    }
                    Err(ReadError::Directory(error)) => return Err(error),
                    Err(ReadError::Document(_)) => scan.unreadable.push(name.into()),
                }
            }
            Ok(scan)
        })
    }

    /// Prepares a check of whether the directory at `path` can be opened, to run
    /// on another thread.
    pub fn check_job(&self, path: &str) -> impl FnOnce() -> Result<(), ScanError> + Send + use<> {
        self.source_job(path, |source, path, mount_point| {
            source.check_directory(path, mount_point)
        })
    }

    /// Prepares a check of whether the document called `name` of the item at `path`
    /// can be read, to run on another thread. It fails with a message for the user.
    pub fn check_document_job(
        &self,
        path: &str,
        name: &str,
    ) -> impl FnOnce() -> Result<(), String> + Send + use<> {
        let name = name.to_owned();
        self.source_job(path, move |source, path, mount_point| {
            match source.read_document(path, mount_point, &name) {
                Ok(_) => Ok(()),
                Err(ReadError::Directory(error)) => Err(error.to_string()),
                Err(ReadError::Document(error)) => Err(error),
            }
        })
    }

    /// Passes on where the drive with the item at `path` was last mounted.
    fn source_job<T, F>(&self, path: &str, run: F) -> impl FnOnce() -> T + Send + use<T, F>
    where
        F: FnOnce(&dyn DocumentSource, &Path, Option<&str>) -> T + Send,
    {
        let mount_point = self.item(path).and_then(|item| item.mount_point.clone());
        let path = PathBuf::from(path);
        let source = Arc::clone(&self.source);
        move || run(source.as_ref(), &path, mount_point.as_deref())
    }

    /// Prepares a document of the item at `path` with its chunks. If the hash of
    /// its contents is `unchanged_if`, it isn't embedded again.
    fn embed_job(&self, path: &str, name: &str, unchanged_if: Option<Vec<u8>>) -> EmbedJob {
        let name = name.to_owned();
        let to_read = name.clone();
        let read = self.source_job(path, move |source, path, mount_point| {
            source.read_document(path, mount_point, &to_read)
        });
        let embedder = Arc::clone(&self.embedder);
        Box::new(move || {
            let Contents { text, hash, file } = read().map_err(EmbedError::Read)?;
            if unchanged_if.is_some_and(|unchanged| unchanged == hash) {
                return Ok(Embedded::Unchanged(file));
            }
            let ranges = split(&text);
            let texts = ranges.iter().map(|range| text[range.clone()].to_owned());
            let texts: Vec<_> = texts.collect();
            let embeddings = if texts.is_empty() {
                Vec::new()
            } else {
                embedder
                    .embed(&name, &texts)
                    .map_err(|error| EmbedError::Embedder(error.to_string()))?
            };
            if embeddings.len() != texts.len() {
                let message = "There isn't one embedding for each chunk";
                return Err(EmbedError::Embedder(message.into()));
            }
            let chunks = ranges.into_iter().zip(embeddings);
            let chunks = chunks.map(|(range, embedding)| Chunk { range, embedding });
            Ok(Embedded::Document(Document {
                name,
                hash,
                file: Some(file),
                chunks: chunks.collect(),
            }))
        })
    }

    /// Keeps the result of scanning the item at `path`. It's idle if there are
    /// documents to register, update, rename or remove, and enabled if there are
    /// none. If it
    /// couldn't be scanned, or the result couldn't be saved, its status stays.
    pub fn apply_scan(&mut self, path: &str, scan: Result<Scan, ScanError>) -> Result<(), String> {
        // The item may have been disabled or processed since the scan started.
        if !self.can_be_scanned(path) {
            return Ok(());
        }
        let compared = self.compare(path, scan)?;
        let status = match compared {
            Ok(changes) if changes.remaining.is_empty() => Status::Enabled,
            Ok(_) => Status::Idle,
            Err(_) => return Ok(()),
        };
        if find_item(&mut self.items, path)?.status == status {
            return Ok(());
        }
        self.set_status(path, status, None)
            .map_err(|message| self.fail_check(path, message))
    }

    /// Keeps that the store failed while checking the item at `path`, so that its
    /// row doesn't look up to date. Without any check, it would be scanned again
    /// right away.
    fn fail_check(&mut self, path: &str, message: String) -> String {
        let error = CheckError::Store(message.clone());
        self.checks.insert(path.to_owned(), Err(error));
        message
    }

    /// Finds what has to be done for the item at `path` to match `scan`, and
    /// keeps how much it is.
    fn compare(
        &mut self,
        path: &str,
        scan: Result<Scan, ScanError>,
    ) -> Result<Result<Processing, ScanError>, String> {
        let item = find_item(&mut self.items, path)?;
        let scan = match scan {
            Ok(scan) => scan,
            Err(error) => {
                let failed = CheckError::Scan(error.clone());
                self.checks.insert(item.path.clone(), Err(failed));
                return Ok(Err(error));
            }
        };
        let registered = match registered(self.store.as_mut(), &self.modified, path) {
            Ok(registered) => registered,
            Err(error) => {
                let message = couldnt_check(item, error);
                return Err(self.fail_check(path, message));
            }
        };
        let changes = scan.changes(&registered, self.formats);
        self.save_scanned(path, &scan, &changes.confirmed)?;
        let item = find_item(&mut self.items, path)?;
        let pending = Pending {
            new: changes.new.len(),
            deleted: changes.deleted.len(),
            modified: changes.modified.len(),
            renamed: changes.renamed.len(),
            unreadable: scan.unreadable.len(),
        };
        self.checks.insert(item.path.clone(), Ok(pending));
        self.modified
            .insert(item.path.clone(), changes.modified.clone());
        let remaining = to_process(changes, &registered);
        let processing = Processing {
            total: remaining.len(),
            remaining,
            // Left empty: `plan_processing` takes the action from the entry
            // that locked the item.
            ..Processing::default()
        };
        // Another instance may have changed them.
        if item.document_count != registered.len() {
            Rc::make_mut(item).document_count = registered.len();
        }
        Ok(Ok(processing))
    }

    /// Saves where the drive with the item at `path` is mounted, as `scan` found,
    /// and what the files `confirmed` unchanged are like now. Only that changed
    /// for them, so it isn't left for processing.
    fn save_scanned(
        &mut self,
        path: &str,
        scan: &Scan,
        confirmed: &[(String, FileState)],
    ) -> Result<(), String> {
        let item = find_item(&mut self.items, path)?;
        if item.mount_point != scan.mount_point {
            let mount_point = scan.mount_point.as_deref();
            if let Err(error) = self.store.set_mount_point(path, mount_point) {
                let message = couldnt_check(item, error);
                return Err(self.fail_check(path, message));
            }
            Rc::make_mut(item).mount_point = scan.mount_point.clone();
        }
        if !confirmed.is_empty()
            && let Err(error) = self.store.confirm_files(path, confirmed)
        {
            let message = couldnt_check(item, error);
            return Err(self.fail_check(path, message));
        }
        Ok(())
    }

    /// Locks the idle item at `path` until it's processed. Next, scan it and
    /// call [`Self::plan_processing`].
    pub fn start_processing(&mut self, path: &str) -> Result<(), String> {
        self.check_unlocked(path)?;
        let item = find_item(&mut self.items, path)?;
        if item.status != Status::Idle {
            return Err("Only idle directories can be processed".into());
        }
        let action = item_action(ActionKind::StartProcessing, item);
        let title = item.title.clone();
        let couldnt_start = format!("Couldn't start processing {title}");
        // This comes first, so that the item isn't locked if it fails.
        let action = self
            .record_action(action)
            .map_err(|error| format!("{couldnt_start}: {error}"))?;
        let processing = Processing {
            action: Some(action),
            ..Processing::default()
        };
        self.processing.insert(path.to_owned(), processing);
        self.trace_step(Some(action), TraceStep::Started { title: &title });
        Ok(())
    }

    /// Prepares what [`Self::process_next`] does for the item at `path`. If it
    /// couldn't be scanned, it's unlocked and stays idle.
    pub fn plan_processing(
        &mut self,
        path: &str,
        scan: Result<Scan, ScanError>,
    ) -> Result<(), String> {
        let action = self.processing.get(path).and_then(|started| started.action);
        let store_failed = |error| (FailureReason::Store, error);
        let planned = self
            .compare(path, scan)
            .map_err(store_failed)
            .and_then(|compared| {
                let title = &find_item(&mut self.items, path)
                    .map_err(store_failed)?
                    .title;
                compared.map_err(|error| {
                    let error = format!("Couldn't process {title}: {error}");
                    (FailureReason::Scan, error)
                })
            });
        match planned {
            Ok(processing) => {
                let processing = Processing {
                    action,
                    ..processing
                };
                let count = |is_kind: fn(&Change) -> bool| {
                    processing
                        .remaining
                        .iter()
                        .filter(|change| is_kind(change))
                        .count()
                };
                let scanned = TraceStep::Scanned {
                    to_register: count(|change| matches!(change, Change::Add(_))),
                    to_update: count(|change| matches!(change, Change::Update { .. })),
                    to_rename: count(|change| matches!(change, Change::Rename(_))),
                    to_remove: count(|change| matches!(change, Change::Remove(_))),
                };
                self.processing.insert(path.to_owned(), processing);
                self.trace_step(action, scanned);
                Ok(())
            }
            Err((reason, error)) => {
                self.end_processing(path);
                Err(self.notify_failure(action, reason, error))
            }
        }
    }

    /// Removes one document of the item at `path`, or returns how to prepare one
    /// to register. Once nothing is left, the item is unlocked and enabled. If
    /// documents were skipped, that's an error instead.
    ///
    /// After an error, the item is unlocked and stays idle. What was done until
    /// then is kept, so processing it again continues from there.
    pub fn process_next(&mut self, path: &str) -> Result<Step, String> {
        let Some(processing) = self.processing.get(path) else {
            return Err("This directory isn't being processed".into());
        };
        match processing.remaining.front() {
            Some(Change::Add(name)) => Ok(Step::Embed(self.embed_job(path, name, None))),
            Some(Change::Update { name, hash }) => {
                let job = self.embed_job(path, name, Some(hash.clone()));
                Ok(Step::Embed(job))
            }
            Some(Change::Rename(renamed)) => {
                let (renamed, action) = (renamed.clone(), processing.action);
                let Renamed { from, to, file } = &renamed;
                let saved = self.store.rename_document(path, from, to, file);
                self.finish_change(path, saved)?;
                self.trace_step(action, TraceStep::Renamed { from, to });
                Ok(Step::Continue)
            }
            Some(Change::Remove(name)) => {
                let (name, action) = (name.clone(), processing.action);
                let removed = self.store.remove_document(path, &name);
                self.finish_change(path, removed)?;
                self.trace_step(action, TraceStep::Removed { name: &name });
                Ok(Step::Continue)
            }
            None => self.finish_processing(path).map(|()| Step::Done),
        }
    }

    /// Registers or updates the `document` of the item at `path` that resulted
    /// from a job of [`Self::process_next`]. If only this document couldn't be
    /// read, it's skipped. Other errors are like those of [`Self::process_next`].
    pub fn finish_document(
        &mut self,
        path: &str,
        document: Result<Embedded, EmbedError>,
    ) -> Result<(), String> {
        let Some(processing) = self.processing.get_mut(path) else {
            return Err("This directory isn't being processed".into());
        };
        let (name, is_update) = match processing.remaining.front() {
            Some(Change::Add(name)) => (name.clone(), false),
            Some(Change::Update { name, .. }) => (name.clone(), true),
            _ => return Err("There is no document to register".into()),
        };
        let action = processing.action;
        match document {
            Ok(Embedded::Document(document)) => {
                let approach = self.embedder.approach();
                let saved = if is_update {
                    self.store.replace_document(path, &document, approach)
                } else {
                    self.store.add_document(path, &document, approach)
                };
                self.finish_change(path, saved)?;
                let (name, chunks) = (&name, document.chunks.len());
                let step = if is_update {
                    let chunks = Some(chunks);
                    TraceStep::Updated { name, chunks }
                } else {
                    TraceStep::Registered { name, chunks }
                };
                self.trace_step(action, step);
                Ok(())
            }
            Ok(Embedded::Unchanged(file)) => {
                let confirmed = self.store.confirm_files(path, &[(name.clone(), file)]);
                self.finish_change(path, confirmed)?;
                let name = &name;
                self.trace_step(action, TraceStep::Updated { name, chunks: None });
                Ok(())
            }
            Err(EmbedError::Read(ReadError::Document(error))) => {
                processing.skipped.push(format!("{name}: {error}"));
                processing.remaining.pop_front();
                let error = error.to_string();
                let skipped = TraceStep::Skipped {
                    name: &name,
                    error: &error,
                };
                self.trace_step(action, skipped);
                Ok(())
            }
            Err(EmbedError::Read(ReadError::Directory(error))) => {
                Err(self.stop_processing(path, FailureReason::MissingDirectory, error))
            }
            Err(EmbedError::Embedder(error)) => {
                let error = format!("Couldn't embed {name}: {error}");
                Err(self.stop_processing(path, FailureReason::Embedder, error))
            }
        }
    }

    /// Counts the first of the remaining changes to the item at `path` as done,
    /// if it was `saved`.
    fn finish_change(&mut self, path: &str, saved: io::Result<()>) -> Result<(), String> {
        if let Err(error) = saved {
            return Err(self.stop_processing(path, FailureReason::Store, error));
        }
        let item = find_item(&mut self.items, path)?;
        let processing = self.processing.get_mut(path);
        let change = processing.and_then(|processing| processing.remaining.pop_front());
        let count = &mut Rc::make_mut(item).document_count;
        let mut unknown = Pending::default();
        let pending = match self.checks.get_mut(path) {
            Some(Ok(pending)) => pending,
            _ => &mut unknown,
        };
        let left = match change {
            Some(Change::Add(_)) => {
                *count += 1;
                &mut pending.new
            }
            Some(Change::Update { name, .. }) => {
                if let Some(modified) = self.modified.get_mut(path) {
                    modified.retain(|(modified, _)| *modified != name);
                }
                &mut pending.modified
            }
            Some(Change::Rename(_)) => &mut pending.renamed,
            Some(Change::Remove(_)) => {
                *count = count.saturating_sub(1);
                &mut pending.deleted
            }
            None => return Ok(()),
        };
        *left = left.saturating_sub(1);
        Ok(())
    }

    /// Unlocks the item at `path`, and enables it if no documents were skipped.
    /// Either way, tells about it in the Inbox.
    fn finish_processing(&mut self, path: &str) -> Result<(), String> {
        let processing = self.end_processing(path);
        let action = processing.action;
        let title = find_item(&mut self.items, path)?.title.clone();
        if let Some(message) = processing.describe_skipped(&title) {
            let reason = FailureReason::UnreadableDocuments;
            return Err(self.notify_failure(action, reason, message));
        }
        if let Err(error) = self.set_status(path, Status::Enabled, None) {
            return Err(self.notify_failure(action, FailureReason::Store, error));
        }
        let documents = self.item(path).map_or(0, |item| item.document_count);
        self.trace_step(action, TraceStep::Finished { documents });
        let title = &title;
        self.notify(Event::Processed { title, documents }, action)
    }

    /// Unlocks the item at `path`, which stays idle, and returns a message about
    /// the `error` and the documents skipped before. It's also in the Inbox.
    fn stop_processing(
        &mut self,
        path: &str,
        reason: FailureReason,
        error: impl Display,
    ) -> String {
        let processing = self.end_processing(path);
        let title = self.item(path).map_or(path, |item| &item.title);
        let (done, total) = (processing.done(), processing.total);
        let stopped = format!(
            "Processing {title} stopped after {done} of {total} documents: {error}. \
             Process it again to continue"
        );
        let message = match processing.describe_skipped(title) {
            Some(skipped) => format!("{stopped}. {skipped}"),
            None => stopped,
        };
        self.notify_failure(processing.action, reason, message)
    }

    fn check_unlocked(&self, path: &str) -> Result<(), String> {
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
        title: String,
        tags: Vec<String>,
    ) -> Result<(), String> {
        self.check_unlocked(path)?;
        check_details(&title, &tags)?;
        let item = find_item(&mut self.items, path)?;
        // Saving this would make the item look recently updated.
        if item.title == title && item.tags == tags {
            return Ok(());
        }
        let action = Action {
            name: title.clone(),
            ..item_action(ActionKind::EditItem, item)
        };
        let id = self
            .store
            .edit_item(path, &title, &tags, &action)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        let item = Rc::make_mut(item);
        item.title = title;
        item.tags = tags;
        self.show_action(id, action);
        Ok(())
    }

    /// Disables the item at `path`, which removes its documents, or enables it
    /// again if it's disabled.
    pub fn toggle_disabled(&mut self, path: &str) -> Result<(), String> {
        self.check_unlocked(path)?;
        let item = find_item(&mut self.items, path)?;
        let status = item.status.toggled();
        let kind = match status {
            Status::Disabled => ActionKind::DisableItem,
            Status::Enabled | Status::Idle => ActionKind::EnableItem,
        };
        let action = item_action(kind, item);
        self.set_status(path, status, Some(action))
    }

    /// There is only an `action` if the user did this.
    fn set_status(
        &mut self,
        path: &str,
        status: Status,
        action: Option<Action>,
    ) -> Result<(), String> {
        let item = find_item(&mut self.items, path)?;
        let id = self
            .store
            .set_status(path, status, action.as_ref())
            .map_err(|error| format!("Couldn't change the status of {}: {error}", item.title))?;
        let item = Rc::make_mut(item);
        item.status = status;
        if status == Status::Disabled {
            item.document_count = 0;
            item.mount_point = None;
            self.checks.remove(path);
            self.modified.remove(path);
        }
        if let Some((id, action)) = id.zip(action) {
            self.show_action(id, action);
        }
        Ok(())
    }

    pub fn add_tag(&mut self, tag: Tag) -> Result<(), String> {
        if tag.name.is_empty() {
            return Err("Enter a name".into());
        }
        let name = tag.name.to_lowercase();
        if self.tags.iter().any(|tag| tag.name.to_lowercase() == name) {
            return Err("There is already a tag with this name".into());
        }

        let action = Action {
            kind: ActionKind::CreateTag,
            name: tag.name.clone(),
            path: None,
            created_at: Timestamp::now(),
        };
        let id = self
            .store
            .add_tag(&tag, &action)
            .map_err(|error| format!("Couldn't save the tag: {error}"))?;
        self.tags.push(tag);
        self.show_action(id, action);
        Ok(())
    }
}

/// Fails if either failed, with the messages of both.
fn both(first: Result<(), String>, second: Result<(), String>) -> Result<(), String> {
    match (first, second) {
        (Err(first), Err(second)) => Err(format!("{first}. {second}")),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

/// What the user is doing to `item` now.
fn item_action(kind: ActionKind, item: &ItemRecord) -> Action {
    Action {
        kind,
        name: item.title.clone(),
        path: Some(item.path.clone()),
        created_at: Timestamp::now(),
    }
}

/// Tells that the documents of `item` couldn't be checked.
fn couldnt_check(item: &ItemRecord, error: io::Error) -> String {
    format!("Couldn't check the documents of {}: {error}", item.title)
}

/// What has to be done for the `registered` documents to match the `changes`
/// found. Removing and renaming come first, as embedding can fail.
fn to_process(changes: Changes, registered: &HashMap<String, Registered>) -> VecDeque<Change> {
    let deleted = changes.deleted.into_iter().map(Change::Remove);
    let renamed = changes.renamed.into_iter().map(Change::Rename);
    let modified = changes.modified.into_iter().map(|(name, _)| {
        let hash = registered[&name].hash.clone();
        Change::Update { name, hash }
    });
    let new = changes.new.into_iter().map(Change::Add);
    deleted.chain(renamed).chain(modified).chain(new).collect()
}

/// The documents registered for the item at `path` in the `store`, with what the
/// files of those that the last scan found `modified` were like then, so that
/// scanning again doesn't hash or read them while they stay like that.
fn registered(
    store: &mut dyn Store,
    modified: &HashMap<String, Vec<(String, FileState)>>,
    path: &str,
) -> io::Result<HashMap<String, Registered>> {
    let mut registered = store.documents(path)?;
    for (name, file) in modified.get(path).into_iter().flatten() {
        if let Some(document) = registered.get_mut(name) {
            document.found_modified = Some(file.clone());
        }
    }
    Ok(registered)
}

fn find_item<'a>(
    items: &'a mut [Rc<ItemRecord>],
    path: &str,
) -> Result<&'a mut Rc<ItemRecord>, String> {
    items
        .iter_mut()
        .find(|item| item.path == path)
        .ok_or("This directory is no longer in the list".into())
}

/// Returns the number that the user `entered`, or a message for them.
fn check_number(entered: &str, allowed: RangeInclusive<usize>) -> Result<usize, String> {
    let number = entered.trim().parse().ok();
    number
        .filter(|number| allowed.contains(number))
        .ok_or_else(|| {
            let (first, last) = (allowed.start(), allowed.end());
            format!("Enter a number from {first} to {last}")
        })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, sync::Mutex};

    use super::*;
    use crate::{
        adapters::mock::{MockEmbedder, MockStore},
        application::ports::ChunksJob,
        domain::{FileStamp, MAX_TAGS, Registered, TraceEvent, TraceKind},
    };

    fn contents(text: &str) -> Contents {
        Contents {
            text: text.into(),
            hash: text.into(),
            file: FileState {
                stamp: FileStamp {
                    size: text.len() as u64,
                    modified: Timestamp::UNIX_EPOCH,
                },
                hash: text.into(),
                // Well after it was written.
                seen_at: "1970-01-02T00:00:00Z".parse().unwrap(),
            },
        }
    }

    /// Finds no documents, but fails if there is an error.
    struct FakeSource(Option<ScanError>);

    impl DocumentSource for FakeSource {
        fn check_directory(&self, _: &Path, _: Option<&str>) -> Result<(), ScanError> {
            self.0.clone().map_or(Ok(()), Err)
        }

        fn scan(&self, directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError> {
            self.check_directory(directory, mount_point)?;
            Ok(Scan::default())
        }

        /// The bytes of each document are its name.
        fn hash_file(
            &self,
            directory: &Path,
            mount_point: Option<&str>,
            name: &str,
        ) -> Result<Vec<u8>, ReadError> {
            self.read_document(directory, mount_point, name)
                .map(|contents| contents.file.hash)
        }

        /// The text of each document is its name.
        fn read_document(
            &self,
            directory: &Path,
            mount_point: Option<&str>,
            name: &str,
        ) -> Result<Contents, ReadError> {
            self.check_directory(directory, mount_point)
                .map_err(ReadError::Directory)?;
            Ok(contents(name))
        }
    }

    fn catalog_from(store: impl Store + 'static) -> Catalog {
        Catalog::load(store, FakeSource(None), MockEmbedder).unwrap()
    }

    fn empty_catalog() -> Catalog {
        catalog_from(MockStore::empty())
    }

    fn item(title: &'static str, path: &'static str) -> ItemRecord {
        ItemRecord {
            title: title.into(),
            path: path.into(),
            tags: Vec::new(),
            created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            status: Status::Enabled,
            document_count: 0,
            mount_point: None,
        }
    }

    fn idle_item(title: &'static str, path: &'static str) -> ItemRecord {
        ItemRecord {
            status: Status::Idle,
            ..item(title, path)
        }
    }

    /// What the files of documents read with [`contents`] are like.
    fn stamp(name: &str) -> FileStamp {
        contents(name).file.stamp
    }

    fn scan(names: &[&'static str]) -> Result<Scan, ScanError> {
        Ok(Scan {
            names: names
                .iter()
                .map(|name| ((*name).into(), stamp(name)))
                .collect(),
            ..Scan::default()
        })
    }

    /// The names of the documents registered for the item at `path`, in order.
    fn registered_names(catalog: &mut Catalog, path: &str) -> Vec<String> {
        let mut names: Vec<_> = catalog.store.documents(path).unwrap().into_keys().collect();
        names.sort_unstable();
        names
    }

    fn process(catalog: &mut Catalog, path: &str, names: &[&'static str]) -> Result<(), String> {
        catalog.start_processing(path)?;
        catalog.plan_processing(path, scan(names))?;
        while take_step(catalog, path)? {}
        Ok(())
    }

    /// Returns whether there may be more to do.
    fn take_step(catalog: &mut Catalog, path: &str) -> Result<bool, String> {
        match catalog.process_next(path)? {
            Step::Embed(job) => catalog.finish_document(path, job()).map(|()| true),
            Step::Continue => Ok(true),
            Step::Done => Ok(false),
        }
    }

    fn tag(name: &'static str) -> Tag {
        Tag {
            name: name.into(),
            description: "".into(),
            color: Color::from_rgb(0xf38ba8),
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
        let mut catalog = empty_catalog();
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
        process(&mut catalog, "/a", &["1.md", "2.md"]).unwrap();
        assert_eq!(catalog.items()[0].document_count, 2);
        assert_saved(&mut catalog);
        catalog.toggle_disabled("/a").unwrap();
        assert_eq!(catalog.items()[0].document_count, 0);
        assert_saved(&mut catalog);
    }

    #[test]
    fn scans_decide_between_idle_and_enabled() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        let mut scanned = |names: &[&'static str]| {
            catalog.apply_scan("/a", scan(names)).unwrap();
            assert_saved(&mut catalog);
            let pending = catalog.check("/a").unwrap().clone().unwrap();
            let status = catalog.items()[0].status;
            if status == Status::Idle {
                process(&mut catalog, "/a", names).unwrap();
                assert_eq!(catalog.items()[0].status, Status::Enabled);
                assert_eq!(catalog.check("/a"), Some(&Ok(Pending::default())));
                assert_eq!(catalog.items()[0].document_count, names.len());
            }
            (status, pending.new, pending.deleted)
        };
        assert_eq!(scanned(&[]), (Status::Enabled, 0, 0));
        assert_eq!(scanned(&["1", "2"]), (Status::Idle, 2, 0));
        assert_eq!(scanned(&["1", "2"]), (Status::Enabled, 0, 0));
        assert_eq!(scanned(&["2", "3"]), (Status::Idle, 1, 1));
        assert_eq!(scanned(&[]), (Status::Idle, 0, 2));
    }

    #[test]
    fn formats_allow_only_text_until_chosen_and_persist() {
        let mut catalog = empty_catalog();
        assert_eq!(catalog.formats(), Formats::default());
        catalog.set_format(Format::Pdf, true).unwrap();
        assert!(catalog.formats().allows(Format::Pdf));
        let mut store = MockStore::empty();
        store
            .set_formats(Formats::default().with(Format::Docx, true))
            .unwrap();
        let formats = catalog_from(store).formats();
        assert!(formats.allows(Format::Docx) && !formats.allows(Format::Pdf));
    }

    #[test]
    fn formats_decide_what_is_new_but_never_remove_what_was_registered() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        let names = ["a.md", "b.pdf"];
        let scanned = |catalog: &mut Catalog| {
            catalog.apply_scan("/a", scan(&names)).unwrap();
            let pending = catalog.check("/a").unwrap().clone().unwrap();
            (catalog.items()[0].status, pending.new, pending.deleted)
        };
        assert_eq!(scanned(&mut catalog), (Status::Idle, 1, 0));
        process(&mut catalog, "/a", &names).unwrap();
        assert_eq!(catalog.items()[0].document_count, 1);
        assert_eq!(scanned(&mut catalog), (Status::Enabled, 0, 0));

        // Items are checked again, and the PDF is new now.
        catalog.set_format(Format::Pdf, true).unwrap();
        assert_eq!(catalog.check("/a"), None);
        assert_eq!(scanned(&mut catalog), (Status::Idle, 1, 0));
        process(&mut catalog, "/a", &names).unwrap();
        assert_eq!(catalog.items()[0].document_count, 2);

        // Leaving PDFs out again keeps the one registered.
        catalog.set_format(Format::Pdf, false).unwrap();
        assert_eq!(scanned(&mut catalog), (Status::Enabled, 0, 0));
        assert_eq!(catalog.store.documents("/a").unwrap().len(), 2);
        // Until its file is gone.
        catalog.apply_scan("/a", scan(&["a.md"])).unwrap();
        let pending = catalog.check("/a").unwrap().clone().unwrap();
        assert_eq!((pending.new, pending.deleted), (0, 1));
    }

    #[test]
    fn items_being_processed_keep_their_plan_when_formats_change() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        catalog.apply_scan("/a", scan(&["a.md", "b.pdf"])).unwrap();
        catalog.apply_scan("/b", scan(&[])).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog
            .plan_processing("/a", scan(&["a.md", "b.pdf"]))
            .unwrap();
        catalog.set_format(Format::Pdf, true).unwrap();
        assert!(catalog.check("/a").is_some());
        assert_eq!(catalog.check("/b"), None);
        while take_step(&mut catalog, "/a").unwrap() {}
        let a = catalog.items().iter().find(|item| item.path == "/a");
        assert_eq!(a.unwrap().document_count, 1);
    }

    #[test]
    fn formats_that_cannot_be_saved_stay_as_they_were() {
        let store = Failing {
            store: MockStore::empty(),
            fails: Fails::Formats,
        };
        let mut catalog = catalog_from(store);
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.apply_scan("/a", scan(&[])).unwrap();
        assert!(catalog.set_format(Format::Pdf, true).is_err());
        assert_eq!(catalog.formats(), Formats::default());
        assert!(catalog.check("/a").is_some());
    }

    #[test]
    fn unmounted_drives_change_nothing_until_they_are_back() {
        let mut catalog = empty_catalog();
        let mounted = |names| Scan {
            mount_point: Some("/mnt".into()),
            ..scan(names).unwrap()
        };
        let not_mounted = ScanError::NotMounted("/mnt".into());
        catalog.add_item(idle_item("A", "/mnt/a")).unwrap();
        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        process(&mut catalog, "/mnt/a", &["1"]).unwrap();
        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        assert_saved(&mut catalog);

        for status in [Status::Enabled, Status::Idle] {
            catalog.set_status("/mnt/a", status, None).unwrap();
            let before = catalog.items().to_vec();
            catalog
                .apply_scan("/mnt/a", Err(not_mounted.clone()))
                .unwrap();
            assert_eq!(catalog.items(), before);
            let failed = CheckError::Scan(not_mounted.clone());
            assert_eq!(catalog.check("/mnt/a"), Some(&Err(failed)));
        }

        // The drive can also go missing right before processing.
        catalog.start_processing("/mnt/a").unwrap();
        let error = catalog.plan_processing("/mnt/a", Err(not_mounted));
        assert!(error.unwrap_err().contains("No drive is mounted at /mnt"));
        assert!(!catalog.is_processing("/mnt/a"));
        assert_eq!(catalog.items()[0].document_count, 1);

        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Enabled);
        assert_saved(&mut catalog);
    }

    #[test]
    fn late_scans_are_ignored() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog.apply_scan("/a", scan(&[])).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Idle);
        catalog.plan_processing("/a", scan(&[])).unwrap();
        assert!(!take_step(&mut catalog, "/a").unwrap());

        catalog.toggle_disabled("/a").unwrap();
        catalog.apply_scan("/a", scan(&["1"])).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Disabled);
        assert_eq!(catalog.check("/a"), None);
        catalog.apply_scan("/unknown", scan(&["1"])).unwrap();
    }

    #[test]
    fn directories_cannot_be_added_again_with_another_spelling() {
        const SPELLINGS: [&str; 4] = ["/a/b", "/a/b/", "//a//b", "/a/./b"];
        for saved in SPELLINGS {
            let mut catalog = empty_catalog();
            catalog.add_item(item("A", saved)).unwrap();
            assert_eq!(catalog.items()[0].path, "/a/b");

            // Older versions of the app saved paths as they were entered.
            let mut store = MockStore::empty();
            store
                .add_item(&item("A", saved), &Action::example())
                .unwrap();
            let mut older = catalog_from(store);
            for added in SPELLINGS {
                assert!(catalog.add_item(item("B", added)).is_err(), "{added}");
                assert!(older.add_item(item("B", added)).is_err(), "{added}");
            }
        }
    }

    #[test]
    fn created_items_are_idle_and_need_a_readable_directory() {
        let new = |path: &str| NewItem {
            title: "A".into(),
            path: path.into(),
            tags: Vec::new(),
            created_at: item("", "").created_at,
        };
        let mut catalog = empty_catalog();
        catalog.create_item(new("/a/")).unwrap();
        assert_eq!(*catalog.items()[0], idle_item("A", "/a"));
        assert_saved(&mut catalog);

        let source = FakeSource(Some(ScanError::NotFound));
        let mut catalog = Catalog::load(MockStore::empty(), source, MockEmbedder).unwrap();
        let mut error = |path| catalog.create_item(new(path)).unwrap_err();
        assert_eq!(error("/a"), "Folder not found");
        // Other mistakes are reported first.
        assert_eq!(error("a"), "Enter the full path of the directory");
        assert!(catalog.items().is_empty());
    }

    #[test]
    fn relative_paths_are_rejected() {
        let mut catalog = empty_catalog();
        for path in ["a", "./a", "../a", "~/a"] {
            assert!(catalog.add_item(item("A", path)).is_err(), "{path}");
        }
        assert!(catalog.items().is_empty());
    }

    #[test]
    fn new_items_come_first_and_need_a_title_and_unique_path() {
        let mut catalog = empty_catalog();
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
        let mut catalog = empty_catalog();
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
        let mut catalog = empty_catalog();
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
    fn quit_on_close_defaults_to_false_and_persists() {
        let mut catalog = empty_catalog();
        assert!(!catalog.quit_on_close());
        catalog.set_quit_on_close(true).unwrap();
        assert!(catalog.quit_on_close());
        catalog.set_quit_on_close(false).unwrap();
        assert!(!catalog.quit_on_close());

        let mut store = MockStore::empty();
        store.set_quit_on_close(true).unwrap();
        assert!(catalog_from(store).quit_on_close());
    }

    #[test]
    fn progress_does_not_go_back_when_one_of_several_items_finishes() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.add_item(idle_item("B", "/b")).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog.start_processing("/b").unwrap();
        catalog.plan_processing("/a", scan(&["1", "2"])).unwrap();
        catalog.plan_processing("/b", scan(&["3", "4"])).unwrap();

        while take_step(&mut catalog, "/a").unwrap() {}
        assert!(!catalog.is_processing("/a"));
        assert_eq!(catalog.processing_progress(), Some(50));

        let Step::Embed(job) = catalog.process_next("/b").unwrap() else {
            panic!("expected embed step");
        };
        catalog.finish_document("/b", job()).unwrap();
        assert_eq!(catalog.processing_progress(), Some(75));

        while take_step(&mut catalog, "/b").unwrap() {}
        assert_eq!(catalog.processing_progress(), None);

        // A new batch starts from zero.
        catalog.add_item(idle_item("C", "/c")).unwrap();
        catalog.start_processing("/c").unwrap();
        catalog.plan_processing("/c", scan(&["5", "6"])).unwrap();
        assert_eq!(catalog.processing_progress(), Some(0));
    }

    #[test]
    fn results_that_arrive_after_an_interruption_are_refused() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", scan(&["1", "2"])).unwrap();
        let Step::Embed(job) = catalog.process_next("/a").unwrap() else {
            panic!("expected embed step");
        };
        catalog.finish_document("/a", job()).unwrap();
        let Step::Embed(late) = catalog.process_next("/a").unwrap() else {
            panic!("expected embed step");
        };

        assert_eq!(catalog.interrupt_processing(), ["/a"]);
        assert!(catalog.finish_document("/a", late()).is_err());
        let item = catalog.item("/a").unwrap();
        assert_eq!(item.status, Status::Idle);
        assert_eq!(item.document_count, 1);

        // It can be processed again, and continues where it stopped.
        process(&mut catalog, "/a", &["1", "2"]).unwrap();
        let item = catalog.item("/a").unwrap();
        assert_eq!(item.status, Status::Enabled);
        assert_eq!(item.document_count, 2);
    }

    #[test]
    fn processing_progress_aggregates_all_jobs_and_interrupt_unlocks_them() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.add_item(idle_item("B", "/b")).unwrap();
        assert_eq!(catalog.processing_progress(), None);

        catalog.start_processing("/a").unwrap();
        catalog.start_processing("/b").unwrap();
        assert_eq!(catalog.processing_progress(), Some(0));

        catalog.plan_processing("/a", scan(&["1", "2"])).unwrap();
        catalog.plan_processing("/b", scan(&["3", "4"])).unwrap();
        assert_eq!(catalog.processing_progress(), Some(0));

        let Step::Embed(job) = catalog.process_next("/a").unwrap() else {
            panic!("expected embed step");
        };
        catalog.finish_document("/a", job()).unwrap();
        assert_eq!(catalog.processing_progress(), Some(25));

        let Step::Embed(job) = catalog.process_next("/b").unwrap() else {
            panic!("expected embed step");
        };
        catalog.finish_document("/b", job()).unwrap();
        assert_eq!(catalog.processing_progress(), Some(50));

        let mut interrupted = catalog.interrupt_processing();
        interrupted.sort();
        assert_eq!(interrupted, ["/a", "/b"]);
        assert_eq!(catalog.processing_progress(), None);
        assert!(!catalog.is_processing("/a"));
        assert!(!catalog.is_processing("/b"));
    }

    #[test]
    fn processing_locks_idle_items_and_enables_them() {
        let mut catalog = empty_catalog();
        let idle = idle_item("A", "/a");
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

        catalog.plan_processing("/a", scan(&[])).unwrap();
        assert!(!take_step(&mut catalog, "/a").unwrap());
        assert!(!catalog.is_processing("/a"));
        assert_eq!(*catalog.items()[1], item("A", "/a"));
        catalog.toggle_disabled("/a").unwrap();
    }

    /// Has documents that can't be read or embedded, and one at which its drive
    /// goes missing.
    struct Unreliable;

    impl DocumentSource for Unreliable {
        fn check_directory(&self, _: &Path, _: Option<&str>) -> Result<(), ScanError> {
            Ok(())
        }

        fn scan(&self, _: &Path, _: Option<&str>) -> Result<Scan, ScanError> {
            Ok(Scan::default())
        }

        fn hash_file(
            &self,
            directory: &Path,
            mount_point: Option<&str>,
            name: &str,
        ) -> Result<Vec<u8>, ReadError> {
            self.read_document(directory, mount_point, name)
                .map(|contents| contents.file.hash)
        }

        fn read_document(
            &self,
            _: &Path,
            _: Option<&str>,
            name: &str,
        ) -> Result<Contents, ReadError> {
            match name {
                "locked" | "secret" => Err(ReadError::Document("Permission denied".into())),
                "unmounted" => Err(ReadError::Directory(ScanError::NotMounted("/mnt".into()))),
                "blank" => Ok(contents(" \n")),
                _ => Ok(contents(name)),
            }
        }
    }

    impl Embedder for Unreliable {
        fn approach(&self) -> &str {
            "unreliable"
        }

        fn embed(&self, _: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
            assert_ne!(texts.len(), 0, "blank documents need no embeddings");
            match texts[0].as_str() {
                "refused" => Err(io::Error::other("Quota exceeded")),
                "miscounted" => Ok(Vec::new()),
                _ => Ok(vec![vec![1.0]; texts.len()]),
            }
        }

        fn embed_query(&self, query: &str) -> io::Result<Vec<f32>> {
            let mut embeddings = self.embed("", &[query.to_owned()])?;
            Ok(embeddings.remove(0))
        }
    }

    #[test]
    fn unreadable_documents_are_skipped_and_other_errors_stop_processing() {
        let processed = |names: &[&'static str]| {
            let mut store = MockStore::empty();
            store
                .add_item(&idle_item("A", "/a"), &Action::example())
                .unwrap();
            let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
            let result = process(&mut catalog, "/a", names);
            assert!(!catalog.is_processing("/a"));
            assert_saved(&mut catalog);
            let item = &catalog.items()[0];
            assert_eq!(item.status == Status::Enabled, result.is_ok());
            let pending = catalog.check("/a").unwrap().clone().unwrap();
            assert_eq!(item.document_count + pending.new, names.len());
            (item.document_count, result.err().unwrap_or_default())
        };
        assert_eq!(processed(&["a", "blank"]), (2, String::new()));
        let one = "Couldn't read a document of A: locked: Permission denied";
        assert_eq!(processed(&["a", "locked", "z"]), (2, one.into()));
        let two = "Couldn't read 2 documents of A, such as locked: Permission denied";
        assert_eq!(processed(&["a", "locked", "secret"]), (1, two.into()));

        let miscounted = "Couldn't embed miscounted: There isn't one embedding for each chunk";
        for (name, reason) in [
            ("refused", "Couldn't embed refused: Quota exceeded"),
            ("unmounted", "No drive is mounted at /mnt"),
            ("miscounted", miscounted),
        ] {
            // The locked one was skipped rather than done.
            let stopped = format!(
                "Processing A stopped after 1 of 4 documents: {reason}. \
                 Process it again to continue"
            );
            let expected = format!("{stopped}. {one}");
            assert_eq!(processed(&["a", "locked", name, "z"]), (1, expected));
            let expected = stopped.replace("of 4", "of 3");
            assert_eq!(processed(&["a", name, "z"]), (1, expected));
        }
    }

    #[test]
    fn deleted_documents_are_removed_even_if_embedding_fails() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        process(&mut catalog, "/a", &["a", "z"]).unwrap();
        let names = ["a", "refused"];
        catalog.apply_scan("/a", scan(&names)).unwrap();
        assert!(process(&mut catalog, "/a", &names).is_err());
        assert_eq!(registered_names(&mut catalog, "/a"), ["a"]);
        assert_eq!(catalog.items()[0].document_count, 1);
    }

    #[test]
    fn processing_tells_the_inbox_how_it_ended_and_which_action_started_it() {
        use crate::domain::NotificationKind::{self, ProcessingFailed};

        let notified = |names: &[&'static str]| {
            let mut store = MockStore::empty();
            store
                .add_item(&idle_item("A", "/a"), &Action::example())
                .unwrap();
            let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
            let result = process(&mut catalog, "/a", names);
            let started = catalog.actions()[0].clone();
            assert_eq!(started.action.kind, ActionKind::StartProcessing);
            let [saved] = catalog.notifications() else {
                panic!("there should be exactly one notification");
            };
            let saved = Rc::clone(saved);
            let notification = &saved.notification;
            assert_eq!(notification.action, Some(started.id));
            if let Err(error) = result {
                assert_eq!(notification.message, error);
            }
            let stored = catalog.store.notifications(None, 10).unwrap();
            assert_eq!(stored, [(*saved).clone()]);
            (notification.kind, notification.message.clone())
        };
        let processed = (
            NotificationKind::Processed,
            "Finished processing A. It has 2 documents".to_owned(),
        );
        assert_eq!(notified(&["a", "z"]), processed);
        let reason = |names| notified(names).0;
        use FailureReason::*;
        assert_eq!(
            reason(&["a", "locked"]),
            ProcessingFailed(UnreadableDocuments)
        );
        assert_eq!(reason(&["a", "refused"]), ProcessingFailed(Embedder));
        assert_eq!(
            reason(&["a", "unmounted"]),
            ProcessingFailed(MissingDirectory)
        );

        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        let unmounted = Err(ScanError::NotMounted("/mnt".into()));
        let error = catalog.plan_processing("/a", unmounted).unwrap_err();
        let notification = &catalog.notifications()[0].notification;
        assert_eq!(notification.kind, ProcessingFailed(Scan));
        assert_eq!(notification.message, error);
        assert_eq!(notification.action, Some(catalog.actions()[0].id));

        // Stopping isn't a failure, as the user did it.
        catalog.start_processing("/a").unwrap();
        catalog.interrupt_processing();
        assert_eq!(catalog.notifications().len(), 1);
    }

    /// The kinds of the steps of the last action, which are saved too.
    fn traced(catalog: &mut Catalog) -> Vec<TraceKind> {
        let action = catalog.actions()[0].id;
        let trace = catalog.trace(action).expect("the job should have a trace");
        let trace = trace.clone();
        let kinds: Vec<_> = trace.events.iter().map(|event| event.kind).collect();
        let stored = catalog.store.trace_events(action).unwrap();
        assert_eq!(stored, trace.events);
        assert!(trace.events.iter().all(|event| event.action == action));
        kinds
    }

    #[test]
    fn processing_is_traced_from_start_to_end() {
        use TraceKind::*;

        let traced_processing = |names: &[&'static str]| {
            let mut store = MockStore::empty();
            store
                .add_item(&idle_item("A", "/a"), &Action::example())
                .unwrap();
            let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
            let _ = process(&mut catalog, "/a", names);
            let action = catalog.actions()[0].id;
            let outcome = catalog.trace_outcome(action).unwrap();
            (traced(&mut catalog), outcome)
        };
        assert_eq!(
            traced_processing(&["a", "z"]),
            (
                vec![
                    Started,
                    Scanned,
                    DocumentRegistered,
                    DocumentRegistered,
                    Finished
                ],
                Outcome::Succeeded
            )
        );
        assert_eq!(
            traced_processing(&["a", "locked"]),
            (
                vec![
                    Started,
                    Scanned,
                    DocumentRegistered,
                    DocumentSkipped,
                    Failed(FailureReason::UnreadableDocuments)
                ],
                Outcome::Failed
            )
        );
        assert_eq!(
            traced_processing(&["refused"]).0,
            [Started, Scanned, Failed(FailureReason::Embedder)]
        );
        assert_eq!(
            traced_processing(&["a", "unmounted"]),
            (
                vec![
                    Started,
                    Scanned,
                    DocumentRegistered,
                    Failed(FailureReason::MissingDirectory)
                ],
                Outcome::Failed
            )
        );

        // Removing documents, and a scan that fails.
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        process(&mut catalog, "/a", &["a", "z"]).unwrap();
        catalog.apply_scan("/a", scan(&["a"])).unwrap();
        process(&mut catalog, "/a", &["a"]).unwrap();
        assert_eq!(
            traced(&mut catalog),
            [Started, Scanned, DocumentRemoved, Finished]
        );
        let scanned = catalog.trace(catalog.actions()[0].id).unwrap().events[1].clone();
        assert!(
            scanned
                .message
                .starts_with("Scanned: 0 documents to register and 1 document to remove")
        );

        catalog.apply_scan("/a", scan(&["a", "b"])).unwrap();
        catalog.start_processing("/a").unwrap();
        let unmounted = Err(ScanError::NotMounted("/mnt".into()));
        catalog.plan_processing("/a", unmounted).unwrap_err();
        assert_eq!(traced(&mut catalog), [Started, Failed(FailureReason::Scan)]);
    }

    #[test]
    fn interrupted_processing_ends_its_trace_and_ignores_late_results() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        let action = catalog.actions()[0].id;
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Running));
        catalog.plan_processing("/a", scan(&["1", "2"])).unwrap();
        let Step::Embed(late) = catalog.process_next("/a").unwrap() else {
            panic!("expected embed step");
        };
        catalog.interrupt_processing();
        assert!(catalog.finish_document("/a", late()).is_err());

        use TraceKind::*;
        assert_eq!(traced(&mut catalog), [Started, Scanned, Interrupted]);
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Stopped));
        let trace = catalog.trace(action).unwrap();
        assert!(
            trace.events[2]
                .message
                .starts_with("Stopped by you after 0 of 2 documents")
        );
    }

    /// Starts and plans processing the item at `path`, which has `names`.
    fn planned(catalog: &mut Catalog, path: &str, names: &[&'static str]) -> ActionId {
        catalog.start_processing(path).unwrap();
        let action = catalog.actions()[0].id;
        catalog.plan_processing(path, scan(names)).unwrap();
        action
    }

    /// Reads and registers the next document of the item at `path`.
    fn process_one(catalog: &mut Catalog, path: &str) {
        let Step::Embed(job) = catalog.process_next(path).unwrap() else {
            panic!("expected embed step");
        };
        catalog.finish_document(path, job()).unwrap();
    }

    fn interruption(catalog: &Catalog, action: ActionId) -> String {
        let trace = catalog.trace(action).unwrap();
        let last = trace.events.last().unwrap();
        assert_eq!(last.kind, TraceKind::Interrupted);
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Stopped));
        without_duration(&last.message).to_owned()
    }

    /// A message of a step without how long the step took, which is added to it.
    fn without_duration(message: &str) -> &str {
        message
            .rsplit_once(" (")
            .map_or(message, |(message, _)| message)
    }

    #[test]
    fn interruptions_count_the_documents_done_and_not_those_skipped() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        let action = planned(&mut catalog, "/a", &["a", "locked", "m", "n"]);
        process_one(&mut catalog, "/a");
        // This one can't be read, so it's skipped rather than done. Documents
        // are processed in the order of their names.
        process_one(&mut catalog, "/a");
        catalog.interrupt_processing();
        assert_eq!(
            interruption(&catalog, action),
            "Stopped by you after 1 of 4 documents"
        );
        assert_eq!(
            catalog.trace(action).unwrap().events.len(),
            // Started, Scanned, Registered, Skipped and Interrupted.
            5
        );
    }

    #[test]
    fn each_item_interrupted_at_once_ends_the_trace_of_its_own_job() {
        let mut store = MockStore::empty();
        for (title, path) in [("A", "/a"), ("B", "/b")] {
            store
                .add_item(&idle_item(title, path), &Action::example())
                .unwrap();
        }
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        let a = planned(&mut catalog, "/a", &["1", "2", "3"]);
        let b = planned(&mut catalog, "/b", &["1", "2"]);
        assert_ne!(a, b);
        process_one(&mut catalog, "/a");
        process_one(&mut catalog, "/a");
        let mut paths = catalog.interrupt_processing();
        paths.sort();
        assert_eq!(paths, ["/a", "/b"]);
        assert_eq!(
            interruption(&catalog, a),
            "Stopped by you after 2 of 3 documents"
        );
        assert_eq!(
            interruption(&catalog, b),
            "Stopped by you after 0 of 2 documents"
        );
        // Nothing of one job is in the trace of the other.
        for action in [a, b] {
            let trace = catalog.trace(action).unwrap();
            assert!(trace.events.iter().all(|event| event.action == action));
        }
    }

    #[test]
    fn stopping_before_anything_is_planned_does_not_count_documents() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        let action = catalog.actions()[0].id;
        catalog.interrupt_processing();
        assert_eq!(interruption(&catalog, action), "Stopped by you");
    }

    #[test]
    fn searches_are_traced_until_they_end_or_are_cancelled() {
        use TraceKind::*;

        let mut catalog = empty_catalog();
        let sent = Timestamp::UNIX_EPOCH;
        let cat = catalog.record_search("cat", sent).unwrap();
        assert_eq!(catalog.trace_outcome(cat), Some(Outcome::Running));
        catalog.search_analyzed(Some(cat));
        catalog.search_compared(Some(cat));
        catalog.record_query("cat", sent, &[], Some(cat)).unwrap();
        // Cancelling it now changes nothing.
        catalog.cancel_search(Some(cat));
        assert_eq!(
            traced(&mut catalog),
            [QuerySent, QueryAnalyzed, Compared, Selected]
        );
        assert_eq!(catalog.trace_outcome(cat), Some(Outcome::Succeeded));

        let dog = catalog.record_search("dog", sent).unwrap();
        catalog
            .record_search_failure("dog", Some(dog), "offline")
            .unwrap();
        assert_eq!(traced(&mut catalog), [QuerySent, SearchFailed]);
        assert_eq!(catalog.trace_outcome(dog), Some(Outcome::Failed));

        let cow = catalog.record_search("cow", sent).unwrap();
        catalog.search_analyzed(Some(cow));
        catalog.cancel_search(Some(cow));
        assert_eq!(traced(&mut catalog), [QuerySent, QueryAnalyzed, Cancelled]);
        assert_eq!(catalog.trace_outcome(cow), Some(Outcome::Stopped));

        // Searches whose action wasn't saved have no trace.
        catalog.search_analyzed(None);
        catalog.cancel_search(None);
    }

    #[test]
    fn traces_of_earlier_sessions_are_loaded_and_may_be_unfinished() {
        let mut store = MockStore::empty();
        let action = store.add_action(&Action::example()).unwrap();
        let sent = TraceEvent::from_step(
            TraceStep::QuerySent { text: "cat" },
            action,
            Timestamp::UNIX_EPOCH,
            None,
        );
        store.add_trace_events(std::slice::from_ref(&sent)).unwrap();
        let mut catalog = catalog_from(store);
        assert_eq!(catalog.trace(action), None);
        catalog.load_trace(action).unwrap();
        assert_eq!(catalog.trace(action).unwrap().events, [sent]);
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Unfinished));

        // Actions without steps, such as those from before traces, have none.
        let other = ActionId(action.0 + 1);
        catalog.load_trace(other).unwrap();
        assert_eq!(catalog.trace(other).unwrap().events, []);
    }

    #[test]
    fn steps_that_cannot_be_saved_are_kept_and_tried_again() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let failing = Failing {
            store,
            fails: Fails::Trace,
        };
        let mut catalog = catalog_from(failing);
        // The job isn't stopped by it.
        process(&mut catalog, "/a", &["a"]).unwrap();
        let action = catalog.actions()[0].id;
        assert_eq!(catalog.trace(action).unwrap().events.len(), 4);
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Succeeded));
        let error = catalog.trace_save_error().unwrap();
        assert!(
            error.starts_with("Couldn't save the steps of jobs"),
            "{error}"
        );
    }

    /// Saves everything in a [`MockStore`], except for what `fails`.
    struct Failing {
        store: MockStore,
        fails: Fails,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fails {
        Documents,
        Removal,
        Status,
        Trace,
        Count,
        Formats,
    }

    impl Failing {
        fn fail_if(&self, fails: Fails) -> io::Result<()> {
            if self.fails == fails {
                return Err(io::Error::other("disk full"));
            }
            Ok(())
        }
    }

    impl Store for Failing {
        fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
            self.store.load()
        }
        fn add_item(&mut self, item: &ItemRecord, action: &Action) -> io::Result<ActionId> {
            self.store.add_item(item, action)
        }
        fn add_tag(&mut self, tag: &Tag, action: &Action) -> io::Result<ActionId> {
            self.store.add_tag(tag, action)
        }
        fn edit_item(
            &mut self,
            path: &str,
            title: &str,
            tags: &[String],
            action: &Action,
        ) -> io::Result<ActionId> {
            self.store.edit_item(path, title, tags, action)
        }
        fn set_status(
            &mut self,
            path: &str,
            status: Status,
            action: Option<&Action>,
        ) -> io::Result<Option<ActionId>> {
            self.fail_if(Fails::Status)?;
            self.store.set_status(path, status, action)
        }
        fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()> {
            self.store.set_mount_point(path, mount_point)
        }
        fn documents(&mut self, path: &str) -> io::Result<HashMap<String, Registered>> {
            self.store.documents(path)
        }
        fn add_document(
            &mut self,
            path: &str,
            document: &Document,
            approach: &str,
        ) -> io::Result<()> {
            self.fail_if(Fails::Documents)?;
            self.store.add_document(path, document, approach)
        }
        fn replace_document(
            &mut self,
            path: &str,
            document: &Document,
            approach: &str,
        ) -> io::Result<()> {
            self.fail_if(Fails::Documents)?;
            self.store.replace_document(path, document, approach)
        }
        fn rename_document(
            &mut self,
            path: &str,
            from: &str,
            to: &str,
            file: &FileState,
        ) -> io::Result<()> {
            self.fail_if(Fails::Documents)?;
            self.store.rename_document(path, from, to, file)
        }
        fn confirm_files(&mut self, path: &str, files: &[(String, FileState)]) -> io::Result<()> {
            self.fail_if(Fails::Documents)?;
            self.store.confirm_files(path, files)
        }
        fn keep_documents(
            &mut self,
            path: &str,
            files: &[(String, FileState)],
            action: &Action,
        ) -> io::Result<ActionId> {
            self.fail_if(Fails::Documents)?;
            self.store.keep_documents(path, files, action)
        }
        fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()> {
            self.fail_if(Fails::Removal)?;
            self.store.remove_document(path, name)
        }
        fn api_key(&mut self) -> io::Result<Option<String>> {
            self.store.api_key()
        }
        fn set_api_key(&mut self, key: Option<&str>) -> io::Result<()> {
            self.store.set_api_key(key)
        }
        fn parallel_embeds(&mut self) -> io::Result<Option<usize>> {
            self.store.parallel_embeds()
        }
        fn set_parallel_embeds(&mut self, limit: usize) -> io::Result<()> {
            self.store.set_parallel_embeds(limit)
        }
        fn result_limit(&mut self) -> io::Result<Option<usize>> {
            self.store.result_limit()
        }
        fn set_result_limit(&mut self, limit: usize) -> io::Result<()> {
            self.store.set_result_limit(limit)
        }
        fn add_query(
            &mut self,
            text: &str,
            created_at: Timestamp,
            found: &[DocumentMatch],
        ) -> io::Result<QueryId> {
            self.store.add_query(text, created_at, found)
        }
        fn queries(
            &mut self,
            before: Option<QueryId>,
            limit: usize,
        ) -> io::Result<Vec<SavedQuery>> {
            self.store.queries(before, limit)
        }
        fn query_documents(&mut self, id: QueryId) -> io::Result<Vec<DocumentMatch>> {
            self.store.query_documents(id)
        }
        fn query_batch_size(&mut self) -> io::Result<Option<usize>> {
            self.store.query_batch_size()
        }
        fn set_query_batch_size(&mut self, size: usize) -> io::Result<()> {
            self.store.set_query_batch_size(size)
        }
        fn quit_on_close(&mut self) -> io::Result<Option<bool>> {
            self.store.quit_on_close()
        }
        fn set_quit_on_close(&mut self, quit: bool) -> io::Result<()> {
            self.store.set_quit_on_close(quit)
        }
        fn formats(&mut self) -> io::Result<Option<Formats>> {
            self.store.formats()
        }
        fn set_formats(&mut self, formats: Formats) -> io::Result<()> {
            self.fail_if(Fails::Formats)?;
            self.store.set_formats(formats)
        }
        fn add_action(&mut self, action: &Action) -> io::Result<ActionId> {
            self.store.add_action(action)
        }
        fn actions(
            &mut self,
            before: Option<ActionId>,
            limit: usize,
        ) -> io::Result<Vec<SavedAction>> {
            self.store.actions(before, limit)
        }
        fn add_notification(&mut self, notification: &Notification) -> io::Result<NotificationId> {
            self.store.add_notification(notification)
        }
        fn notifications(
            &mut self,
            before: Option<NotificationId>,
            limit: usize,
        ) -> io::Result<Vec<SavedNotification>> {
            self.store.notifications(before, limit)
        }
        fn remove_notification(&mut self, id: NotificationId) -> io::Result<()> {
            self.store.remove_notification(id)
        }
        fn count_notifications(&mut self) -> io::Result<usize> {
            self.fail_if(Fails::Count)?;
            self.store.count_notifications()
        }
        fn add_trace_events(&mut self, events: &[TraceEvent]) -> io::Result<()> {
            self.fail_if(Fails::Trace)?;
            self.store.add_trace_events(events)
        }
        fn trace_events(&mut self, action: ActionId) -> io::Result<Vec<TraceEvent>> {
            self.store.trace_events(action)
        }
        fn chunks_job(&self, approach: &str) -> ChunksJob {
            self.store.chunks_job(approach)
        }
    }

    #[test]
    fn store_failures_are_told_in_the_inbox_when_it_can_be_saved() {
        use crate::domain::NotificationKind::ProcessingFailed;

        for fails in [Fails::Documents, Fails::Status] {
            let mut store = MockStore::empty();
            store
                .add_item(&idle_item("A", "/a"), &Action::example())
                .unwrap();
            let store = Failing { store, fails };
            let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
            let names: &[&'static str] = if fails == Fails::Documents {
                &["a"]
            } else {
                &[]
            };
            let error = process(&mut catalog, "/a", names).unwrap_err();
            assert!(error.contains("disk full"), "{error}");
            // Saving the notification worked, so its error isn't added.
            assert!(!error.contains("inbox"), "{error}");
            assert!(!catalog.is_processing("/a"));
            let started = catalog.actions()[0].clone();
            assert_eq!(started.action.kind, ActionKind::StartProcessing);
            let [saved] = catalog.notifications() else {
                panic!("there should be exactly one notification");
            };
            let saved = Rc::clone(saved);
            let notification = &saved.notification;
            assert_eq!(notification.kind, ProcessingFailed(FailureReason::Store));
            assert_eq!(notification.message, error);
            assert_eq!(notification.action, Some(started.id));
            let stored = catalog.store.notifications(None, 10).unwrap();
            assert_eq!(stored, [(*saved).clone()]);
            // The trace ends with it, as the message is the same.
            let trace = catalog.trace(started.id).unwrap();
            let last = trace.events.last().unwrap();
            assert_eq!(last.kind, TraceKind::Failed(FailureReason::Store));
            assert_eq!(without_duration(&last.message), error);
            assert_eq!(catalog.trace_outcome(started.id), Some(Outcome::Failed));
        }
    }

    #[test]
    fn a_document_that_cannot_be_removed_ends_the_trace_with_a_store_failure() {
        use TraceKind::*;

        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let store = Failing {
            store,
            fails: Fails::Removal,
        };
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        process(&mut catalog, "/a", &["a", "z"]).unwrap();
        catalog.apply_scan("/a", scan(&["a"])).unwrap();
        let error = process(&mut catalog, "/a", &["a"]).unwrap_err();
        assert!(error.contains("disk full"), "{error}");
        // Nothing says it was removed, as it wasn't.
        assert_eq!(
            traced(&mut catalog),
            [Started, Scanned, Failed(FailureReason::Store)]
        );
        let action = catalog.actions()[0].id;
        assert_eq!(catalog.trace_outcome(action), Some(Outcome::Failed));
    }

    #[test]
    fn searches_tell_the_inbox_what_they_found_or_why_they_failed() {
        use crate::domain::NotificationKind;

        let mut catalog = empty_catalog();
        let sent = Timestamp::UNIX_EPOCH;
        let cat = catalog.record_search("cat", sent).unwrap();
        catalog.record_query("cat", sent, &[], Some(cat)).unwrap();
        let dog = catalog.record_search("dog", sent).unwrap();
        catalog
            .record_search_failure("dog", Some(dog), "offline")
            .unwrap();
        let notifications: Vec<_> = catalog
            .notifications()
            .iter()
            .map(|saved| {
                let notification = &saved.notification;
                (
                    notification.kind,
                    notification.message.as_str(),
                    notification.action,
                )
            })
            .collect();
        let expected = [
            (
                NotificationKind::SearchFailed,
                "The search for “dog” failed: offline",
                Some(dog),
            ),
            (
                NotificationKind::Searched,
                "Found 0 documents for “cat”",
                Some(cat),
            ),
        ];
        assert_eq!(notifications, expected);
    }

    #[test]
    fn dismissed_notifications_are_gone_for_good() {
        const SAVED: usize = 2 * NOTIFICATION_BATCH_SIZE;
        let mut store = MockStore::empty();
        for _ in 0..SAVED {
            store.add_notification(&Notification::example()).unwrap();
        }
        let mut catalog = catalog_from(store);
        // Notifications can come before anything is loaded, and in between.
        let sent = Timestamp::UNIX_EPOCH;
        catalog
            .record_search_failure("cat", None, "offline")
            .unwrap();
        catalog.load_notifications().unwrap();
        catalog.record_query("dog", sent, &[], None).unwrap();
        assert_eq!(catalog.notifications().len(), NOTIFICATION_BATCH_SIZE + 2);
        while catalog.has_more_notifications() {
            catalog.load_notifications().unwrap();
        }
        let ids = catalog.notifications().iter().map(|saved| saved.id.0);
        let expected = (1..=SAVED as i64 + 2).rev();
        assert_eq!(ids.collect::<Vec<_>>(), expected.collect::<Vec<_>>());

        let dismissed = NotificationId(SAVED as i64);
        catalog.dismiss_notification(dismissed).unwrap();
        assert!(
            catalog
                .notifications()
                .iter()
                .all(|saved| saved.id != dismissed)
        );
        let stored = catalog.store.notifications(None, SAVED + 2).unwrap();
        let shown: Vec<_> = catalog
            .notifications()
            .iter()
            .map(|n| (**n).clone())
            .collect();
        assert_eq!(stored, shown);
    }

    #[test]
    fn the_notification_count_includes_those_not_loaded() {
        const SAVED: usize = NOTIFICATION_BATCH_SIZE + 1;
        let mut store = MockStore::empty();
        for _ in 0..SAVED {
            store.add_notification(&Notification::example()).unwrap();
        }
        let mut catalog = catalog_from(store);
        assert_eq!(catalog.notification_count(), Some(SAVED));

        catalog
            .record_search_failure("cat", None, "offline")
            .unwrap();
        assert_eq!(catalog.notification_count(), Some(SAVED + 1));
        catalog.load_notifications().unwrap();
        let newest = catalog.notifications()[0].id;
        catalog.dismiss_notification(newest).unwrap();
        assert_eq!(catalog.notification_count(), Some(SAVED));
        // Dismissing one that's gone already changes nothing.
        catalog.dismiss_notification(newest).unwrap();
        assert_eq!(catalog.notification_count(), Some(SAVED));
    }

    #[test]
    fn an_unknown_notification_count_is_known_once_all_are_loaded() {
        let store = Failing {
            store: MockStore::empty(),
            fails: Fails::Count,
        };
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        assert_eq!(catalog.notification_count(), None);
        let sent = Timestamp::UNIX_EPOCH;
        catalog.record_query("cat", sent, &[], None).unwrap();
        assert_eq!(catalog.notification_count(), None);
        catalog.load_notifications().unwrap();
        assert_eq!(catalog.notification_count(), Some(1));
    }

    #[test]
    fn new_notifications_are_taken_once_unless_dismissed_first() {
        let mut catalog = empty_catalog();
        let sent = Timestamp::UNIX_EPOCH;
        catalog.record_query("cat", sent, &[], None).unwrap();
        catalog.record_query("dog", sent, &[], None).unwrap();
        let messages = |taken: Vec<Rc<SavedNotification>>| -> Vec<String> {
            let taken = taken.iter();
            taken
                .map(|saved| saved.notification.message.clone())
                .collect()
        };
        let taken = messages(catalog.take_new_notifications());
        assert_eq!(
            taken,
            ["Found 0 documents for “cat”", "Found 0 documents for “dog”"]
        );
        assert!(catalog.take_new_notifications().is_empty());

        catalog.record_query("bird", sent, &[], None).unwrap();
        let bird = catalog.notifications()[0].id;
        catalog.dismiss_notification(bird).unwrap();
        assert!(catalog.take_new_notifications().is_empty());
    }

    #[test]
    fn chunks_are_embedded_with_the_name_of_their_document() {
        /// Embeds each text as its length.
        struct Titled(String);
        impl Embedder for Titled {
            fn approach(&self) -> &str {
                "titled"
            }
            fn embed(&self, title: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
                assert_eq!(title, self.0);
                Ok(texts.iter().map(|text| vec![text.len() as f32]).collect())
            }
            fn embed_query(&self, _: &str) -> io::Result<Vec<f32>> {
                unreachable!("nothing is searched");
            }
        }

        // The text is the same, and long enough for several chunks.
        let name = "word ".repeat(1000);
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let embedder = Titled(name.clone());
        let mut catalog = Catalog::load(store, FakeSource(None), embedder).unwrap();
        let found = Scan {
            names: [(name.clone(), stamp(&name))].into(),
            ..Scan::default()
        };
        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", Ok(found)).unwrap();
        let Step::Embed(job) = catalog.process_next("/a").unwrap() else {
            panic!("the document has to be embedded");
        };
        let Embedded::Document(document) = job().unwrap() else {
            panic!("the document is new");
        };
        assert_eq!(document.name, name);
        let mut lengths = HashSet::new();
        for chunk in document.chunks {
            assert_eq!(chunk.embedding, [chunk.range.len() as f32]);
            lengths.insert(chunk.range.len());
        }
        assert!(lengths.len() > 1, "mixed up chunks wouldn't be noticed");
    }

    #[test]
    fn changed_files_are_updated_and_moved_ones_renamed() {
        use TraceKind::*;

        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = catalog_from(store);
        process(&mut catalog, "/a", &["a.md", "b.md"]).unwrap();
        // The file of a.md has other bytes, but the same text. b.md was moved.
        let mut changed = scan(&["a.md", "c.md"]).unwrap();
        changed.names.get_mut("a.md").unwrap().size += 1;
        changed.hashes = [
            ("a.md".into(), b"other bytes".to_vec()),
            ("c.md".into(), b"b.md".to_vec()),
        ]
        .into();
        catalog.apply_scan("/a", Ok(changed.clone())).unwrap();
        let pending = Pending {
            modified: 1,
            renamed: 1,
            ..Pending::default()
        };
        assert_eq!(catalog.check("/a"), Some(&Ok(pending)));
        assert_eq!(catalog.items()[0].status, Status::Idle);

        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", Ok(changed)).unwrap();
        assert!(matches!(catalog.process_next("/a"), Ok(Step::Continue)));
        let Step::Embed(job) = catalog.process_next("/a").unwrap() else {
            panic!("a.md has to be read again");
        };
        let Ok(Embedded::Unchanged(file)) = job() else {
            panic!("the text of a.md is the same");
        };
        catalog
            .finish_document("/a", Ok(Embedded::Unchanged(file.clone())))
            .unwrap();
        assert!(matches!(catalog.process_next("/a"), Ok(Step::Done)));
        assert_eq!(catalog.items()[0].status, Status::Enabled);
        assert_eq!(catalog.items()[0].document_count, 2);
        assert_eq!(catalog.check("/a"), Some(&Ok(Pending::default())));

        assert_eq!(registered_names(&mut catalog, "/a"), ["a.md", "c.md"]);
        let a = catalog
            .store
            .documents("/a")
            .unwrap()
            .remove("a.md")
            .unwrap();
        assert_eq!(a.file, Some(file));
        assert_eq!(
            traced(&mut catalog),
            [Started, Scanned, DocumentRenamed, DocumentUpdated, Finished]
        );
        let action = catalog.actions()[0].id;
        let messages: Vec<_> = catalog.trace(action).unwrap().events[1..4]
            .iter()
            .map(|event| event.message.split(" (").next().unwrap().to_owned())
            .collect();
        assert_eq!(
            messages,
            [
                "Scanned: 0 documents to register, 1 document to update, \
                 1 document to rename and 0 documents to remove",
                "Renamed b.md to c.md",
                "Kept the chunks of a.md, as its text didn't change",
            ]
        );
    }

    #[test]
    fn modified_documents_can_be_kept_as_they_are() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = catalog_from(store);
        process(&mut catalog, "/a", &["a.md", "b.md"]).unwrap();
        let mut changed = scan(&["a.md", "b.md"]).unwrap();
        for name in ["a.md", "b.md"] {
            changed.names.get_mut(name).unwrap().size += 1;
            changed.hashes.insert(name.into(), b"other bytes".to_vec());
        }
        catalog.apply_scan("/a", Ok(changed.clone())).unwrap();
        assert_eq!(catalog.modified_documents("/a"), ["a.md", "b.md"]);

        let unknown = ["c.md".to_owned()];
        assert!(catalog.keep_documents("/a", &unknown).is_err());
        catalog.start_processing("/a").unwrap();
        assert!(catalog.keep_documents("/a", &["a.md".into()]).is_err());
        catalog.interrupt_processing();
        let actions = catalog.actions().len();
        catalog.keep_documents("/a", &["a.md".into()]).unwrap();
        assert_eq!(catalog.actions().len(), actions + 1);
        assert_eq!(catalog.actions()[0].action.kind, ActionKind::KeepDocuments);
        // It's scanned again to tell what is left.
        assert_eq!(catalog.check("/a"), None);
        let a = catalog
            .store
            .documents("/a")
            .unwrap()
            .remove("a.md")
            .unwrap();
        let a = a.file.unwrap();
        assert_eq!(
            (a.stamp, a.hash),
            (changed.names["a.md"], b"other bytes".to_vec())
        );

        // Only its file changing again makes it modified once more.
        catalog.apply_scan("/a", Ok(changed.clone())).unwrap();
        assert_eq!(catalog.modified_documents("/a"), ["b.md"]);
        assert_eq!(catalog.items()[0].status, Status::Idle);
        changed
            .hashes
            .insert("a.md".into(), b"edited again".to_vec());
        catalog.apply_scan("/a", Ok(changed.clone())).unwrap();
        assert_eq!(catalog.modified_documents("/a"), ["a.md", "b.md"]);

        // Processed ones are no longer modified.
        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", Ok(changed)).unwrap();
        while take_step(&mut catalog, "/a").unwrap() {}
        assert!(catalog.modified_documents("/a").is_empty());
        assert_eq!(catalog.items()[0].status, Status::Enabled);
    }

    #[test]
    fn documents_found_modified_are_not_read_again_while_their_files_stay_so() {
        /// Has a PDF whose text differs from that registered, and counts how
        /// often it's read.
        struct EditedPdf(Arc<Mutex<usize>>);

        impl DocumentSource for EditedPdf {
            fn check_directory(&self, _: &Path, _: Option<&str>) -> Result<(), ScanError> {
                Ok(())
            }

            fn scan(&self, _: &Path, _: Option<&str>) -> Result<Scan, ScanError> {
                let Scan { names, .. } = scan(&["a.pdf"])?;
                let started_at = contents("a.pdf").file.seen_at;
                Ok(Scan {
                    names,
                    started_at,
                    ..Scan::default()
                })
            }

            fn hash_file(&self, _: &Path, _: Option<&str>, _: &str) -> Result<Vec<u8>, ReadError> {
                Ok(b"a.pdf".to_vec())
            }

            fn read_document(
                &self,
                _: &Path,
                _: Option<&str>,
                _: &str,
            ) -> Result<Contents, ReadError> {
                *self.0.lock().unwrap() += 1;
                Ok(Contents {
                    hash: b"edited".to_vec(),
                    ..contents("a.pdf")
                })
            }
        }

        let mut store = MockStore::empty();
        store
            .add_item(&item("A", "/a"), &Action::example())
            .unwrap();
        // Registered before what its file was like was kept.
        let old = Document {
            name: "a.pdf".into(),
            hash: b"a.pdf".to_vec(),
            ..Document::default()
        };
        store.add_document("/a", &old, "x").unwrap();
        let reads = Arc::new(Mutex::new(0));
        let source = EditedPdf(Arc::clone(&reads));
        let mut catalog = Catalog::load(store, source, MockEmbedder).unwrap();
        catalog.set_format(Format::Pdf, true).unwrap();
        for _ in 0..2 {
            let scan = catalog.scan_job("/a")();
            catalog.apply_scan("/a", scan).unwrap();
            assert_eq!(catalog.modified_documents("/a"), ["a.pdf"]);
        }
        assert_eq!(*reads.lock().unwrap(), 1);
    }

    #[test]
    fn files_found_unchanged_are_kept_as_they_are_now() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = catalog_from(store);
        process(&mut catalog, "/a", &["a.md"]).unwrap();
        let mut touched = scan(&["a.md"]).unwrap();
        let later: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        touched.names.get_mut("a.md").unwrap().modified = later;
        touched.hashes = [("a.md".into(), b"a.md".to_vec())].into();
        catalog.apply_scan("/a", Ok(touched)).unwrap();
        assert_eq!(catalog.check("/a"), Some(&Ok(Pending::default())));
        assert_eq!(catalog.items()[0].status, Status::Enabled);
        let a = catalog
            .store
            .documents("/a")
            .unwrap()
            .remove("a.md")
            .unwrap();
        assert_eq!(a.file.unwrap().stamp.modified, later);
    }

    #[test]
    fn disabled_items_cannot_be_added_again() {
        let mut catalog = empty_catalog();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.toggle_disabled("/a").unwrap();
        let error = catalog.add_item(item("B", "/a")).unwrap_err();
        assert!(error.contains("disabled"), "{error}");
        assert_eq!(catalog.items().len(), 1);
    }

    #[test]
    fn tag_names_are_unique_ignoring_case() {
        let mut catalog = empty_catalog();
        catalog.add_tag(tag("Rust")).unwrap();
        assert!(catalog.add_tag(tag("rust")).is_err());
        assert!(catalog.add_tag(tag("")).is_err());
        assert_eq!(catalog.tags().len(), 1);
    }

    /// Remembers the key and parallel call limit it was given.
    #[derive(Default)]
    struct KeyedEmbedder {
        key: Arc<Mutex<Option<String>>>,
        parallel_embeds: Arc<Mutex<Option<usize>>>,
    }

    impl Embedder for KeyedEmbedder {
        fn approach(&self) -> &str {
            "keyed"
        }
        fn embed(&self, _: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
            Ok(vec![Vec::new(); texts.len()])
        }
        fn embed_query(&self, _: &str) -> io::Result<Vec<f32>> {
            Ok(Vec::new())
        }
        fn set_api_key(&self, key: Option<&str>) {
            *self.key.lock().unwrap() = key.map(str::to_owned);
        }
        fn set_parallel_embeds(&self, limit: usize) {
            *self.parallel_embeds.lock().unwrap() = Some(limit);
        }
    }

    #[test]
    fn api_keys_are_saved_and_used_right_away() {
        let embedder = KeyedEmbedder::default();
        let used = Arc::clone(&embedder.key);
        let used = || used.lock().unwrap().clone();
        let mut catalog = Catalog::load(MockStore::empty(), FakeSource(None), embedder).unwrap();
        assert!(!catalog.has_api_key());

        catalog.set_api_key(" key\n").unwrap();
        assert!(catalog.has_api_key());
        assert_eq!(used().as_deref(), Some("key"));
        assert_eq!(catalog.store.api_key().unwrap().as_deref(), Some("key"));

        for refused in ["", " ", "two words", "k\u{e9}y"] {
            assert!(catalog.set_api_key(refused).is_err(), "{refused}");
            assert_eq!(used().as_deref(), Some("key"));
        }

        catalog.remove_api_key().unwrap();
        assert!(!catalog.has_api_key());
        assert_eq!(used(), None);
        assert_eq!(catalog.store.api_key().unwrap(), None);
    }

    #[test]
    fn searches_find_documents_until_they_are_removed() {
        let search = |catalog: &Catalog, query: &str| -> Result<Vec<String>, String> {
            let embedding = catalog.query_job(query)?()?;
            let ranking = catalog.ranking_job(embedding)()?;
            let found = ranking.select(catalog.result_limit()).into_iter();
            Ok(found.map(|found| found.name).collect())
        };
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        let error = search(&catalog, "cat").unwrap_err();
        assert!(error.contains("Manage"), "{error}");

        // The text of each document is its name.
        process(&mut catalog, "/a", &["a dog", "a cat", "the cat"]).unwrap();
        assert_eq!(search(&catalog, "The Cat?").unwrap()[0], "the cat");
        assert_eq!(search(&catalog, "dog").unwrap()[0], "a dog");
        assert!(search(&catalog, " ").is_err());
        assert_eq!(search(&catalog, "cat").unwrap().len(), 2);
        catalog.set_result_limit("1").unwrap();
        assert_eq!(search(&catalog, "cat").unwrap().len(), 1);

        catalog.toggle_disabled("/a").unwrap();
        assert!(search(&catalog, "cat").is_err());
    }

    #[test]
    fn failed_searches_say_why() {
        let mut store = MockStore::empty();
        store
            .add_item(&idle_item("A", "/a"), &Action::example())
            .unwrap();
        let mut catalog = Catalog::load(store, Unreliable, Unreliable).unwrap();
        process(&mut catalog, "/a", &["a"]).unwrap();
        let error = catalog.query_job("refused").unwrap()().unwrap_err();
        assert_eq!(error, "Couldn't analyze your request: Quota exceeded");
        assert_eq!(catalog.check_document_job("/a", "a")(), Ok(()));
        for (name, reason) in [
            ("locked", "Permission denied"),
            ("unmounted", "No drive is mounted at /mnt"),
        ] {
            let error = catalog.check_document_job("/a", name)().unwrap_err();
            assert_eq!(error, reason);
        }
    }

    #[test]
    fn parallel_embeds_are_saved_if_they_are_in_range() {
        let embedder = KeyedEmbedder::default();
        let used = Arc::clone(&embedder.parallel_embeds);
        let used = || *used.lock().unwrap();
        let mut catalog = Catalog::load(MockStore::empty(), FakeSource(None), embedder).unwrap();
        assert_eq!(catalog.parallel_embeds(), DEFAULT_PARALLEL_EMBEDS);
        assert_eq!(used(), Some(DEFAULT_PARALLEL_EMBEDS));

        for (entered, limit) in [(" 1 ", 1), ("50", 50)] {
            catalog.set_parallel_embeds(entered).unwrap();
            assert_eq!(catalog.parallel_embeds(), limit);
            assert_eq!(used(), Some(limit));
            assert_eq!(catalog.store.parallel_embeds().unwrap(), Some(limit));
        }
        for refused in ["", "0", "51", "-1", "1.5", "four"] {
            assert!(catalog.set_parallel_embeds(refused).is_err(), "{refused}");
            assert_eq!(catalog.parallel_embeds(), 50);
            assert_eq!(used(), Some(50));
        }

        let mut store = MockStore::empty();
        store.set_parallel_embeds(2).unwrap();
        let embedder = KeyedEmbedder::default();
        let used = Arc::clone(&embedder.parallel_embeds);
        let catalog = Catalog::load(store, FakeSource(None), embedder).unwrap();
        assert_eq!(catalog.parallel_embeds(), 2);
        assert_eq!(*used.lock().unwrap(), Some(2));

        // Out-of-range values saved by another version fall back to the default.
        let mut store = MockStore::empty();
        store.set_parallel_embeds(0).unwrap();
        assert_eq!(
            catalog_from(store).parallel_embeds(),
            DEFAULT_PARALLEL_EMBEDS
        );
    }

    #[test]
    fn result_limits_are_saved_if_they_are_in_range() {
        let mut catalog = empty_catalog();
        assert_eq!(catalog.result_limit(), DEFAULT_RESULT_LIMIT);
        for (entered, limit) in [(" 1 ", 1), ("50", 50)] {
            catalog.set_result_limit(entered).unwrap();
            assert_eq!(catalog.result_limit(), limit);
            assert_eq!(catalog.store.result_limit().unwrap(), Some(limit));
        }
        for refused in ["", "0", "51", "-1", "1.5", "ten"] {
            assert!(catalog.set_result_limit(refused).is_err(), "{refused}");
            assert_eq!(catalog.result_limit(), 50);
        }
        let mut store = MockStore::empty();
        store.set_result_limit(5).unwrap();
        assert_eq!(catalog_from(store).result_limit(), 5);
        // Such as one saved by a version with other limits.
        let mut store = MockStore::empty();
        store.set_result_limit(1000).unwrap();
        assert_eq!(catalog_from(store).result_limit(), DEFAULT_RESULT_LIMIT);
    }

    #[test]
    fn query_batch_sizes_are_saved_if_they_are_in_range() {
        let mut catalog = empty_catalog();
        assert_eq!(catalog.query_batch_size(), DEFAULT_QUERY_BATCH_SIZE);
        for (entered, size) in [(" 10 ", 10), ("200", 200)] {
            catalog.set_query_batch_size(entered).unwrap();
            assert_eq!(catalog.query_batch_size(), size);
            assert_eq!(catalog.store.query_batch_size().unwrap(), Some(size));
        }
        for refused in ["", "9", "201", "ten"] {
            assert!(catalog.set_query_batch_size(refused).is_err(), "{refused}");
            assert_eq!(catalog.query_batch_size(), 200);
        }
        let mut store = MockStore::empty();
        store.set_query_batch_size(1).unwrap();
        let size = catalog_from(store).query_batch_size();
        assert_eq!(size, DEFAULT_QUERY_BATCH_SIZE);
    }

    #[test]
    fn history_is_loaded_in_batches_without_gaps_or_repetitions() {
        const SAVED: usize = 20;
        let sent = Timestamp::UNIX_EPOCH;
        let mut store = MockStore::empty();
        for number in 0..SAVED {
            store.add_query(&number.to_string(), sent, &[]).unwrap();
        }
        store.set_query_batch_size(10).unwrap();
        let mut catalog = catalog_from(store);
        let texts = |catalog: &Catalog| -> Vec<usize> {
            let history = catalog.history().iter();
            history.map(|query| query.text.parse().unwrap()).collect()
        };
        assert!(catalog.history().is_empty());

        // Queries can be added before anything is loaded, and in between.
        catalog.record_query("20", sent, &[], None).unwrap();
        assert_eq!(texts(&catalog), [20]);
        catalog.load_history().unwrap();
        catalog.record_query("21", sent, &[], None).unwrap();
        assert_eq!(texts(&catalog), (10..=21).rev().collect::<Vec<_>>());
        assert!(catalog.has_more_history());
        while catalog.has_more_history() {
            catalog.load_history().unwrap();
        }
        assert_eq!(texts(&catalog), (0..=21).rev().collect::<Vec<_>>());
    }

    #[test]
    fn past_queries_keep_what_they_found() {
        let mut catalog = empty_catalog();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        process(&mut catalog, "/a", &["a cat", "the cat"]).unwrap();
        let embedding = catalog.query_job("cat").unwrap()().unwrap();
        let ranking = catalog.ranking_job(embedding)().unwrap();
        let found = ranking.select(catalog.result_limit());
        assert_eq!(found.len(), 2);
        let sent = Timestamp::UNIX_EPOCH;
        catalog.record_query("cat", sent, &found, None).unwrap();
        catalog.toggle_disabled("/a").unwrap();

        let query = Rc::clone(&catalog.history()[0]);
        assert_eq!(query.document_count, 2);
        assert_eq!(catalog.query_documents(query.id).unwrap(), found);
        let saved = catalog.store.queries(None, 1).unwrap();
        assert_eq!(saved, [(*query).clone()]);
    }

    #[test]
    fn only_what_the_user_does_is_recorded() {
        let mut catalog = empty_catalog();
        let sent = Timestamp::UNIX_EPOCH;
        catalog.add_tag(tag("Rust")).unwrap();
        catalog
            .create_item(NewItem {
                title: "A".into(),
                path: "/a/".into(),
                tags: Vec::new(),
                created_at: sent,
            })
            .unwrap();
        process(&mut catalog, "/a", &["1"]).unwrap();
        catalog.apply_scan("/a", scan(&["1", "2"])).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Idle);
        catalog.edit_item("/a", "B".into(), Vec::new()).unwrap();
        catalog.toggle_disabled("/a").unwrap();
        catalog.toggle_disabled("/a").unwrap();
        catalog.record_search("cat", sent).unwrap();
        catalog.record_query("cat", sent, &[], None).unwrap();

        // None of these change anything.
        assert!(catalog.add_tag(tag("rust")).is_err());
        assert!(catalog.add_item(item("C", "/a")).is_err());
        assert!(catalog.edit_item("/a", "".into(), Vec::new()).is_err());
        catalog.edit_item("/a", "B".into(), Vec::new()).unwrap();
        assert!(catalog.start_processing("/unknown").is_err());
        assert!(catalog.toggle_disabled("/unknown").is_err());

        let actions = catalog.actions().iter().rev().map(|saved| {
            let action = &saved.action;
            (action.kind, action.name.as_str(), action.path.as_deref())
        });
        let expected = [
            (ActionKind::CreateTag, "Rust", None),
            (ActionKind::CreateItem, "A", Some("/a")),
            (ActionKind::StartProcessing, "A", Some("/a")),
            (ActionKind::EditItem, "B", Some("/a")),
            (ActionKind::DisableItem, "B", Some("/a")),
            (ActionKind::EnableItem, "B", Some("/a")),
            (ActionKind::Ask, "cat", None),
        ];
        assert_eq!(actions.collect::<Vec<_>>(), expected);
        assert_eq!(catalog.actions()[5].action.created_at, sent);

        let shown: Vec<_> = catalog.actions().iter().map(|a| (**a).clone()).collect();
        assert_eq!(catalog.store.actions(None, 10).unwrap(), shown);
    }

    #[test]
    fn actions_are_loaded_in_batches_without_gaps_or_repetitions() {
        const SAVED: usize = 2 * ACTION_BATCH_SIZE;
        let sent = Timestamp::UNIX_EPOCH;
        let mut store = MockStore::empty();
        for _ in 0..SAVED {
            store.add_action(&Action::example()).unwrap();
        }
        let mut catalog = catalog_from(store);
        // Actions can be added before anything is loaded, and in between.
        catalog.record_search("cat", sent).unwrap();
        catalog.load_actions().unwrap();
        catalog.record_search("dog", sent).unwrap();
        assert_eq!(catalog.actions().len(), ACTION_BATCH_SIZE + 2);
        while catalog.has_more_actions() {
            catalog.load_actions().unwrap();
        }
        let ids = catalog.actions().iter().map(|saved| saved.id.0);
        let expected = (1..=SAVED as i64 + 2).rev();
        assert_eq!(ids.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
    }

    #[test]
    fn failed_saves_change_nothing() {
        struct BrokenStore {
            /// Whether actions that change nothing else are saved.
            saves_actions: bool,
        }
        impl Store for BrokenStore {
            fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                let items = vec![item("Saved", "/saved"), idle_item("Idle", "/idle")];
                Ok((items, Vec::new()))
            }
            fn add_item(&mut self, _: &ItemRecord, _: &Action) -> io::Result<ActionId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_tag(&mut self, _: &Tag, _: &Action) -> io::Result<ActionId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn edit_item(
                &mut self,
                _: &str,
                _: &str,
                _: &[String],
                _: &Action,
            ) -> io::Result<ActionId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn set_status(
                &mut self,
                _: &str,
                _: Status,
                _: Option<&Action>,
            ) -> io::Result<Option<ActionId>> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn set_mount_point(&mut self, _: &str, _: Option<&str>) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn documents(&mut self, _: &str) -> io::Result<HashMap<String, Registered>> {
                Ok(HashMap::new())
            }
            fn add_document(&mut self, _: &str, _: &Document, _: &str) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn replace_document(&mut self, _: &str, _: &Document, _: &str) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn rename_document(
                &mut self,
                _: &str,
                _: &str,
                _: &str,
                _: &FileState,
            ) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn confirm_files(&mut self, _: &str, _: &[(String, FileState)]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn keep_documents(
                &mut self,
                _: &str,
                _: &[(String, FileState)],
                _: &Action,
            ) -> io::Result<ActionId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn remove_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn api_key(&mut self) -> io::Result<Option<String>> {
                Ok(Some("saved".into()))
            }
            fn set_api_key(&mut self, _: Option<&str>) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn parallel_embeds(&mut self) -> io::Result<Option<usize>> {
                Ok(Some(2))
            }
            fn set_parallel_embeds(&mut self, _: usize) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn result_limit(&mut self) -> io::Result<Option<usize>> {
                Ok(None)
            }
            fn set_result_limit(&mut self, _: usize) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_query(
                &mut self,
                _: &str,
                _: Timestamp,
                _: &[DocumentMatch],
            ) -> io::Result<QueryId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn queries(&mut self, _: Option<QueryId>, _: usize) -> io::Result<Vec<SavedQuery>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn query_documents(&mut self, _: QueryId) -> io::Result<Vec<DocumentMatch>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn query_batch_size(&mut self) -> io::Result<Option<usize>> {
                Ok(None)
            }
            fn set_query_batch_size(&mut self, _: usize) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn quit_on_close(&mut self) -> io::Result<Option<bool>> {
                Ok(None)
            }
            fn set_quit_on_close(&mut self, _: bool) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn formats(&mut self) -> io::Result<Option<Formats>> {
                Ok(None)
            }
            fn set_formats(&mut self, _: Formats) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_action(&mut self, _: &Action) -> io::Result<ActionId> {
                if self.saves_actions {
                    Ok(ActionId(1))
                } else {
                    Err(io::ErrorKind::StorageFull.into())
                }
            }
            fn actions(&mut self, _: Option<ActionId>, _: usize) -> io::Result<Vec<SavedAction>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn add_notification(&mut self, _: &Notification) -> io::Result<NotificationId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn notifications(
                &mut self,
                _: Option<NotificationId>,
                _: usize,
            ) -> io::Result<Vec<SavedNotification>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn remove_notification(&mut self, _: NotificationId) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn count_notifications(&mut self) -> io::Result<usize> {
                Err(io::Error::other("disk I/O error"))
            }
            fn add_trace_events(&mut self, _: &[TraceEvent]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn trace_events(&mut self, _: ActionId) -> io::Result<Vec<TraceEvent>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn chunks_job(&self, _: &str) -> ChunksJob {
                Box::new(|_| Err(io::Error::other("disk I/O error")))
            }
        }

        let embedder = KeyedEmbedder::default();
        let key = Arc::clone(&embedder.key);
        let parallel = Arc::clone(&embedder.parallel_embeds);
        let store = BrokenStore {
            saves_actions: true,
        };
        let mut catalog = Catalog::load(store, FakeSource(None), embedder).unwrap();
        assert!(catalog.set_api_key("new").is_err());
        assert!(catalog.remove_api_key().is_err());
        assert!(catalog.has_api_key());
        assert!(catalog.set_parallel_embeds("8").is_err());
        assert_eq!(catalog.parallel_embeds(), 2);
        assert_eq!(*parallel.lock().unwrap(), Some(2));
        assert!(catalog.set_result_limit("5").is_err());
        assert_eq!(catalog.result_limit(), DEFAULT_RESULT_LIMIT);
        assert!(catalog.set_query_batch_size("10").is_err());
        assert_eq!(catalog.query_batch_size(), DEFAULT_QUERY_BATCH_SIZE);
        assert!(catalog.set_quit_on_close(true).is_err());
        assert!(!catalog.quit_on_close());
        let sent = Timestamp::UNIX_EPOCH;
        assert!(catalog.record_query("cat", sent, &[], None).is_err());
        assert!(catalog.load_history().is_err());
        assert!(catalog.history().is_empty());
        // So it can be tried again.
        assert!(catalog.has_more_history());
        let error = catalog.ranking_job(Vec::new())().err().unwrap();
        assert_eq!(error, "Couldn't search your documents: disk I/O error");
        assert_eq!(key.lock().unwrap().as_deref(), Some("saved"));
        let before = catalog.items().to_vec();
        assert!(catalog.add_item(item("A", "/a")).is_err());
        assert!(catalog.add_tag(tag("a")).is_err());
        assert!(catalog.toggle_disabled("/saved").is_err());
        let edited = catalog.edit_item("/saved", "New".into(), Vec::new());
        assert!(edited.is_err());
        // There is nothing to save here.
        let unchanged = catalog.edit_item("/saved", "Saved".into(), Vec::new());
        assert!(unchanged.is_ok());
        for names in [&[][..], &["1", "2"]] {
            let error = process(&mut catalog, "/idle", names).unwrap_err();
            assert!(
                error.ends_with("Couldn't add this to your inbox: no storage space"),
                "{error}"
            );
            assert!(!catalog.is_processing("/idle"));
        }
        assert!(catalog.notifications().is_empty());
        assert_eq!(catalog.notification_count(), None);
        assert!(catalog.load_notifications().is_err());
        assert!(catalog.has_more_notifications());
        assert!(catalog.dismiss_notification(NotificationId(1)).is_err());
        // What is left to do is still known.
        let pending = catalog.check("/idle").unwrap().clone().unwrap();
        assert_eq!(pending.new, 2);
        assert_eq!(catalog.items(), before);
        assert!(catalog.tags().is_empty());
        // Only processing was started, twice.
        let kinds = catalog.actions().iter().map(|saved| saved.action.kind);
        assert_eq!(kinds.collect::<Vec<_>>(), [ActionKind::StartProcessing; 2]);

        // Nothing starts without a record of it.
        let mut catalog = catalog_from(BrokenStore {
            saves_actions: false,
        });
        assert!(catalog.start_processing("/idle").is_err());
        assert!(!catalog.is_processing("/idle"));
        assert!(catalog.record_search("cat", sent).is_err());
        assert!(catalog.load_actions().is_err());
        assert!(catalog.actions().is_empty());
        assert!(catalog.has_more_actions());
    }

    #[test]
    fn scans_that_cannot_be_saved_are_not_shown_as_up_to_date() {
        #[derive(Clone, Copy, PartialEq)]
        enum Broken {
            Documents,
            MountPoint,
            Status,
        }
        impl Broken {
            fn fail_if(self, broken: Self) -> io::Result<()> {
                if self == broken {
                    return Err(io::Error::other("database is locked"));
                }
                Ok(())
            }
        }
        impl Store for Broken {
            fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                Ok((vec![item("A", "/a")], Vec::new()))
            }
            fn add_item(&mut self, _: &ItemRecord, _: &Action) -> io::Result<ActionId> {
                Ok(ActionId(1))
            }
            fn add_tag(&mut self, _: &Tag, _: &Action) -> io::Result<ActionId> {
                Ok(ActionId(1))
            }
            fn edit_item(
                &mut self,
                _: &str,
                _: &str,
                _: &[String],
                _: &Action,
            ) -> io::Result<ActionId> {
                Ok(ActionId(1))
            }
            fn set_status(
                &mut self,
                _: &str,
                _: Status,
                _: Option<&Action>,
            ) -> io::Result<Option<ActionId>> {
                self.fail_if(Self::Status).map(|()| None)
            }
            fn set_mount_point(&mut self, _: &str, _: Option<&str>) -> io::Result<()> {
                self.fail_if(Self::MountPoint)
            }
            fn documents(&mut self, _: &str) -> io::Result<HashMap<String, Registered>> {
                self.fail_if(Self::Documents).map(|()| HashMap::new())
            }
            fn add_document(&mut self, _: &str, _: &Document, _: &str) -> io::Result<()> {
                Ok(())
            }
            fn replace_document(&mut self, _: &str, _: &Document, _: &str) -> io::Result<()> {
                Ok(())
            }
            fn rename_document(
                &mut self,
                _: &str,
                _: &str,
                _: &str,
                _: &FileState,
            ) -> io::Result<()> {
                Ok(())
            }
            fn confirm_files(&mut self, _: &str, _: &[(String, FileState)]) -> io::Result<()> {
                Ok(())
            }
            fn keep_documents(
                &mut self,
                _: &str,
                _: &[(String, FileState)],
                _: &Action,
            ) -> io::Result<ActionId> {
                Ok(ActionId(1))
            }
            fn remove_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Ok(())
            }
            fn api_key(&mut self) -> io::Result<Option<String>> {
                Ok(None)
            }
            fn set_api_key(&mut self, _: Option<&str>) -> io::Result<()> {
                Ok(())
            }
            fn parallel_embeds(&mut self) -> io::Result<Option<usize>> {
                Ok(None)
            }
            fn set_parallel_embeds(&mut self, _: usize) -> io::Result<()> {
                Ok(())
            }
            fn result_limit(&mut self) -> io::Result<Option<usize>> {
                Ok(None)
            }
            fn set_result_limit(&mut self, _: usize) -> io::Result<()> {
                Ok(())
            }
            fn add_query(
                &mut self,
                _: &str,
                _: Timestamp,
                _: &[DocumentMatch],
            ) -> io::Result<QueryId> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn queries(&mut self, _: Option<QueryId>, _: usize) -> io::Result<Vec<SavedQuery>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn query_documents(&mut self, _: QueryId) -> io::Result<Vec<DocumentMatch>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn query_batch_size(&mut self) -> io::Result<Option<usize>> {
                Ok(None)
            }
            fn set_query_batch_size(&mut self, _: usize) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn quit_on_close(&mut self) -> io::Result<Option<bool>> {
                Ok(None)
            }
            fn set_quit_on_close(&mut self, _: bool) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn formats(&mut self) -> io::Result<Option<Formats>> {
                Ok(None)
            }
            fn set_formats(&mut self, _: Formats) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_action(&mut self, _: &Action) -> io::Result<ActionId> {
                Ok(ActionId(1))
            }
            fn actions(&mut self, _: Option<ActionId>, _: usize) -> io::Result<Vec<SavedAction>> {
                Err(io::Error::other("disk I/O error"))
            }
            fn add_notification(&mut self, _: &Notification) -> io::Result<NotificationId> {
                Ok(NotificationId(1))
            }
            fn notifications(
                &mut self,
                _: Option<NotificationId>,
                _: usize,
            ) -> io::Result<Vec<SavedNotification>> {
                Ok(Vec::new())
            }
            fn remove_notification(&mut self, _: NotificationId) -> io::Result<()> {
                Ok(())
            }
            fn count_notifications(&mut self) -> io::Result<usize> {
                Ok(0)
            }
            fn add_trace_events(&mut self, _: &[TraceEvent]) -> io::Result<()> {
                Ok(())
            }
            fn trace_events(&mut self, _: ActionId) -> io::Result<Vec<TraceEvent>> {
                Ok(Vec::new())
            }
            fn chunks_job(&self, _: &str) -> ChunksJob {
                Box::new(|_| Err(io::Error::other("disk I/O error")))
            }
        }

        for broken in [Broken::Documents, Broken::MountPoint, Broken::Status] {
            let mut catalog = catalog_from(broken);
            let found = Scan {
                mount_point: Some("/".into()),
                ..scan(&["1"]).unwrap()
            };
            let error = catalog.apply_scan("/a", Ok(found)).unwrap_err();
            assert!(error.contains("database is locked"), "{error}");
            assert_eq!(catalog.items()[0].status, Status::Enabled);
            // The row says why, and it isn't scanned again right away.
            let check = catalog.check("/a");
            assert_eq!(check, Some(&Err(CheckError::Store(error))));
        }
    }
}
