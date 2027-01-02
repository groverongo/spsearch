//! What the app needs from elsewhere. Adapters implement these traits, and `main`
//! chooses which ones to use.

use std::{collections::HashMap, io, path::Path};

use jiff::Timestamp;

use crate::domain::{
    Action, ActionId, Contents, Document, DocumentMatch, FileState, Formats, ItemRecord,
    Notification, NotificationId, QueryId, ReadError, Registered, SavedAction, SavedNotification,
    SavedQuery, Scan, ScanError, Status, Tag, TraceEvent,
};

/// Keeps items, their documents with chunks, tags, past queries, what the user
/// did, notifications, the steps of jobs, and settings.
///
/// Changes that take an [`Action`] keep it too. Either both are saved or neither
/// is.
pub trait Store {
    /// All items and tags, in the order to show them.
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)>;
    /// Keeps `item` before the others.
    fn add_item(&mut self, item: &ItemRecord, action: &Action) -> io::Result<ActionId>;
    /// Keeps `tag` after the others.
    fn add_tag(&mut self, tag: &Tag, action: &Action) -> io::Result<ActionId>;
    /// Replaces the title and tags of the item at `path`, which must exist.
    fn edit_item(
        &mut self,
        path: &str,
        title: &str,
        tags: &[String],
        action: &Action,
    ) -> io::Result<ActionId>;
    /// Changes the status of the item at `path`, which must exist. Disabling it
    /// also removes its documents and forgets its mount point. There is only an
    /// `action`, and an id for it, if the user did this.
    fn set_status(
        &mut self,
        path: &str,
        status: Status,
        action: Option<&Action>,
    ) -> io::Result<Option<ActionId>>;
    /// Changes where the drive with the item at `path`, which must exist, was
    /// last mounted.
    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()>;
    /// All documents registered for the item at `path`, by name.
    fn documents(&mut self, path: &str) -> io::Result<HashMap<String, Registered>>;
    /// Registers a document of the item at `path`, which must exist, with its
    /// chunks in order. Their embeddings were made with `approach`. If there is
    /// already a document with this name, that one stays as it is.
    ///
    /// Either all of this is saved before it returns or nothing is, so that
    /// processing can continue from there.
    fn add_document(&mut self, path: &str, document: &Document, approach: &str) -> io::Result<()>;
    /// Registers a document of the item at `path` like [`Self::add_document`],
    /// but first removes the one with the same name, if there is one, with its
    /// chunks. Either all of this is saved or nothing is.
    fn replace_document(
        &mut self,
        path: &str,
        document: &Document,
        approach: &str,
    ) -> io::Result<()>;
    /// Gives the document called `from` of the item at `path` the name `to`,
    /// and keeps that its `file` is like this now. Its chunks stay as they are.
    /// If there is no such document, nothing changes. If one called `to` is
    /// registered already, as another instance registered it, the one called
    /// `from` is removed instead, with its chunks. Either all of this is saved
    /// or nothing is.
    fn rename_document(
        &mut self,
        path: &str,
        from: &str,
        to: &str,
        file: &FileState,
    ) -> io::Result<()>;
    /// Keeps what the `files` of documents of the item at `path` are like now,
    /// by name, whose chunks stay as they are. Names that aren't registered are
    /// left out. Either all of this is saved or nothing is.
    fn confirm_files(&mut self, path: &str, files: &[(String, FileState)]) -> io::Result<()>;
    /// Keeps what the `files` of documents of the item at `path` are like now,
    /// as [`Self::confirm_files`] does, though they changed: the user keeps their
    /// chunks as they are. Either this and the `action` are saved, or neither is.
    fn keep_documents(
        &mut self,
        path: &str,
        files: &[(String, FileState)],
        action: &Action,
    ) -> io::Result<ActionId>;
    /// Removes a document of the item at `path` and its chunks, if it's
    /// registered.
    fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()>;
    /// The key for the embedder that the user saved, if there is one.
    fn api_key(&mut self) -> io::Result<Option<String>>;
    /// Replaces the key for the embedder, or removes it.
    fn set_api_key(&mut self, key: Option<&str>) -> io::Result<()>;
    /// How many embedding calls can run at the same time, if the user chose that.
    fn parallel_embeds(&mut self) -> io::Result<Option<usize>>;
    /// Changes how many embedding calls can run at the same time.
    fn set_parallel_embeds(&mut self, limit: usize) -> io::Result<()>;
    /// How many documents searches should return, if the user chose that.
    fn result_limit(&mut self) -> io::Result<Option<usize>>;
    /// Changes how many documents searches should return.
    fn set_result_limit(&mut self, limit: usize) -> io::Result<()>;
    /// Keeps a query sent at `created_at` with the documents it `found`, in this
    /// order. The items of all of them must exist. Either all of this is saved or
    /// nothing is.
    fn add_query(
        &mut self,
        text: &str,
        created_at: Timestamp,
        found: &[DocumentMatch],
    ) -> io::Result<QueryId>;
    /// Up to `limit` queries, starting with the last one added, or with the one
    /// added before `before`.
    fn queries(&mut self, before: Option<QueryId>, limit: usize) -> io::Result<Vec<SavedQuery>>;
    /// The documents that a query found, as they were then, in the same order.
    /// They stay the same even if documents are removed.
    fn query_documents(&mut self, id: QueryId) -> io::Result<Vec<DocumentMatch>>;
    /// How many queries to load at a time, if the user chose that.
    fn query_batch_size(&mut self) -> io::Result<Option<usize>>;
    /// Changes how many queries to load at a time.
    fn set_query_batch_size(&mut self, size: usize) -> io::Result<()>;
    /// Whether closing the window quits the app, if the user chose that.
    fn quit_on_close(&mut self) -> io::Result<Option<bool>>;
    /// Changes whether closing the window quits the app.
    fn set_quit_on_close(&mut self, quit: bool) -> io::Result<()>;
    /// Which formats new documents are registered in, if the user chose that.
    fn formats(&mut self) -> io::Result<Option<Formats>>;
    /// Changes which formats new documents are registered in.
    fn set_formats(&mut self, formats: Formats) -> io::Result<()>;
    /// Keeps an action that changes nothing else in the store.
    fn add_action(&mut self, action: &Action) -> io::Result<ActionId>;
    /// Up to `limit` actions, starting with the last one added, or with the one
    /// added before `before`.
    fn actions(&mut self, before: Option<ActionId>, limit: usize) -> io::Result<Vec<SavedAction>>;
    /// Keeps a notification. Its action, if it has one, must exist.
    fn add_notification(&mut self, notification: &Notification) -> io::Result<NotificationId>;
    /// Up to `limit` notifications, starting with the last one added, or with the
    /// one added before `before`.
    fn notifications(
        &mut self,
        before: Option<NotificationId>,
        limit: usize,
    ) -> io::Result<Vec<SavedNotification>>;
    /// Deletes a notification, if there is one with this id.
    fn remove_notification(&mut self, id: NotificationId) -> io::Result<()>;
    /// How many notifications there are, loaded or not.
    fn count_notifications(&mut self) -> io::Result<usize>;
    /// Keeps steps of jobs, all or none of them. Their actions must exist.
    fn add_trace_events(&mut self, events: &[TraceEvent]) -> io::Result<()>;
    /// The steps kept for the job that followed `action`, in the order they
    /// were added.
    fn trace_events(&mut self, action: ActionId) -> io::Result<Vec<TraceEvent>>;
    /// Prepares to read all chunks with embeddings made with `approach`, to run
    /// on another thread. The store can be used meanwhile, and it isn't certain
    /// whether changes made since then are included.
    fn chunks_job(&self, approach: &str) -> ChunksJob;
}

/// Calls the function with each chunk, one by one, as all of them may not fit in
/// memory. Those of the same document come one after another.
pub type ChunksJob = Box<dyn FnOnce(&mut dyn FnMut(SavedChunk)) -> io::Result<()> + Send>;

/// What a search needs to know about a chunk.
pub struct SavedChunk<'a> {
    /// The path of the item with the document.
    pub path: &'a str,
    /// The name of the document.
    pub name: &'a str,
    pub embedding: &'a [f32],
}

/// Finds the documents of items. It knows nothing about which of them are
/// registered. Scans run on other threads.
pub trait DocumentSource: Send + Sync {
    /// Checks that `directory` can be read, and that its drive is mounted if it
    /// was last seen at `mount_point`.
    ///
    /// An unmounted drive usually leaves an empty folder, which would otherwise
    /// look as if all documents had been deleted. So if nothing is mounted at
    /// `mount_point`, this must fail with [`ScanError::NotMounted`], even if
    /// `directory` can be read.
    fn check_directory(&self, directory: &Path, mount_point: Option<&str>)
    -> Result<(), ScanError>;
    /// Finds all documents in `directory`, with what their files are like, and
    /// when it started. `mount_point` is where its drive was last seen. Nothing
    /// is hashed: [`Scan::hashes`] are left to the caller.
    ///
    /// Registered documents that are missing from the result are removed, unless
    /// they're in [`Scan::unreadable`]. To not lose any by mistake, this must:
    /// - fail whenever [`Self::check_directory`] would, both before the scan and
    ///   after it, as the drive may be unmounted in the meantime;
    /// - report whatever can't be read as unreadable;
    /// - return where the drive is mounted now, if that can be known, as the next
    ///   scan gets it as `mount_point`.
    fn scan(&self, directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError>;
    /// The SHA-256 hash of the bytes of the file called `name`, as in
    /// [`Scan::names`].
    ///
    /// Like [`Self::read_document`], this must fail with [`ReadError::Directory`]
    /// whenever [`Self::check_directory`] would.
    fn hash_file(
        &self,
        directory: &Path,
        mount_point: Option<&str>,
        name: &str,
    ) -> Result<Vec<u8>, ReadError>;
    /// Reads the document called `name`, as in [`Scan::names`].
    ///
    /// This must fail with [`ReadError::Directory`] whenever
    /// [`Self::check_directory`] would, as other documents can't be read then
    /// either. Characters that aren't valid are replaced rather than refused, and
    /// the same way each time, as chunks are found by their position.
    fn read_document(
        &self,
        directory: &Path,
        mount_point: Option<&str>,
        name: &str,
    ) -> Result<Contents, ReadError>;
}

/// Turns text into embeddings, which are vectors that are close to each other
/// if their texts mean something similar. This runs on other threads and may
/// take long.
pub trait Embedder: Send + Sync {
    /// A name for the way embeddings are made, which is saved with each one. It
    /// must change with anything that makes them impossible to compare with
    /// those made before, such as the model or the number of dimensions.
    fn approach(&self) -> &str;
    /// Embeds parts of the document called `title`, to be found by searches.
    /// Returns one embedding for each of the `texts`, in the same order. Errors
    /// are messages for the user.
    fn embed(&self, title: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>>;
    /// Embeds what the user is looking for, to compare it with embeddings from
    /// [`Self::embed`]. Errors are messages for the user.
    fn embed_query(&self, query: &str) -> io::Result<Vec<f32>>;
    /// Uses the `key` that the user saved from the next call of the others on, or none if it was removed. This must not wait for a call in progress,
    /// as the window would wait too. Embedders that don't need a key ignore it.
    fn set_api_key(&self, _key: Option<&str>) {}
    /// Limits how many calls to [`Self::embed`] and [`Self::embed_query`] may
    /// send requests at the same time from now on. This must not wait for calls
    /// in progress, as the window would wait too. Embedders that don't make
    /// requests ignore it.
    fn set_parallel_embeds(&self, _limit: usize) {}
}
