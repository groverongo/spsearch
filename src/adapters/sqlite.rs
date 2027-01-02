use std::{
    collections::HashMap,
    fmt, fs, io,
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use smol::{block_on, stream::StreamExt};
use sqlx::{
    AssertSqlSafe, Connection, SqliteConnection,
    migrate::{MigrateError, Migrator},
    query, query_as, query_scalar,
    sqlite::SqliteConnectOptions,
};

#[cfg(test)]
use crate::domain::Chunk;
use crate::{
    application::ports::{ChunksJob, SavedChunk, Store},
    domain::{
        Action, ActionId, ActionKind, Color, Document, DocumentMatch, FailureReason, FileStamp,
        FileState, Format, Formats, ItemRecord, Notification, NotificationId, NotificationKind,
        QueryId, Registered, SavedAction, SavedNotification, SavedQuery, Status, Tag, TraceEvent,
        TraceKind,
    },
};

/// Within the user's data folder. Keeps the app's previous name, as the app would
/// otherwise start without the data of its earlier versions.
const DATABASE_PATH: &str = "indexer/indexer.sqlite3";

/// The row in `settings` with the key for the Gemini API.
const API_KEY_SETTING: &str = "gemini_api_key";
const PARALLEL_EMBEDS_SETTING: &str = "parallel_embeds";
const RESULT_LIMIT_SETTING: &str = "result_limit";
const QUERY_BATCH_SIZE_SETTING: &str = "query_batch_size";
const QUIT_ON_CLOSE_SETTING: &str = "quit_on_close";
/// The formats that new documents are registered in, as [`FormatNames`].
const FORMATS_SETTING: &str = "document_formats";

/// How long to wait while another program is writing to the database. Saving
/// blocks the window, so this is much shorter than the default of 5 seconds.
const BUSY_TIMEOUT: Duration = Duration::from_millis(500);

/// How long to keep trying to change the journal mode, and how often. SQLite
/// doesn't wait by itself while another instance is doing the same.
const JOURNAL_TIMEOUT: Duration = Duration::from_secs(5);
const JOURNAL_RETRY_INTERVAL: Duration = Duration::from_millis(5);

/// The files in `migrations/`. Databases remember which ones they have had, and
/// are refused if one of those has changed since.
static MIGRATOR: Migrator = sqlx::migrate!();

/// All chunks embedded with an approach, by document. `CROSS JOIN` makes SQLite
/// go through the tables in this order, so it doesn't have to sort all of them
/// before returning the first one.
const CHUNKS_QUERY: &str = "
    SELECT directories.path, documents.name, chunks.embedding
    FROM documents
    CROSS JOIN directories ON directories.id = documents.directory_id
    CROSS JOIN chunks ON chunks.document_id = documents.id
    WHERE chunks.approach = ?
    ORDER BY documents.id";

/// Keeps items, as directories, their documents with chunks, tags, past queries,
/// what the user did, and settings in an SQLite database.
///
/// Waits for each query, as [`Store`] isn't async.
pub struct SqliteStore {
    path: PathBuf,
    connection: SqliteConnection,
}

/// Which migrations to run.
#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    /// All that the database hasn't had yet.
    Up,
    /// Undoes the last one.
    Down,
}

/// How a [`Status`] is written in the database.
#[derive(sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
enum StatusName {
    Enabled,
    Idle,
    Disabled,
}

impl From<Status> for StatusName {
    fn from(status: Status) -> Self {
        match status {
            Status::Enabled => Self::Enabled,
            Status::Idle => Self::Idle,
            Status::Disabled => Self::Disabled,
        }
    }
}

impl From<StatusName> for Status {
    fn from(name: StatusName) -> Self {
        match name {
            StatusName::Enabled => Self::Enabled,
            StatusName::Idle => Self::Idle,
            StatusName::Disabled => Self::Disabled,
        }
    }
}

/// How [`Formats`] are written in the database: the names of those allowed,
/// separated by commas. Text is always allowed, so it has no name. Names that
/// aren't known, such as those of a later version, are left out when reading.
struct FormatNames(Formats);

impl FormatNames {
    const NAMES: [(Format, &str); 3] = [
        (Format::Pdf, "pdf"),
        (Format::Xlsx, "xlsx"),
        (Format::Docx, "docx"),
    ];
}

impl fmt::Display for FormatNames {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let allowed = Self::NAMES
            .iter()
            .filter(|(format, _)| self.0.allows(*format));
        let names: Vec<_> = allowed.map(|(_, name)| *name).collect();
        formatter.write_str(&names.join(","))
    }
}

impl FromStr for FormatNames {
    type Err = std::convert::Infallible;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let names: Vec<_> = value.split(',').collect();
        let known = Self::NAMES.iter().filter(|(_, name)| names.contains(name));
        let formats = known.fold(Formats::default(), |formats, (format, _)| {
            formats.with(*format, true)
        });
        Ok(Self(formats))
    }
}

/// How an [`ActionKind`] is written in the database.
#[derive(sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
enum ActionName {
    CreateItem,
    StartProcessing,
    EditItem,
    DisableItem,
    EnableItem,
    CreateTag,
    Ask,
    KeepDocuments,
}

impl From<ActionKind> for ActionName {
    fn from(kind: ActionKind) -> Self {
        match kind {
            ActionKind::CreateItem => Self::CreateItem,
            ActionKind::StartProcessing => Self::StartProcessing,
            ActionKind::EditItem => Self::EditItem,
            ActionKind::DisableItem => Self::DisableItem,
            ActionKind::EnableItem => Self::EnableItem,
            ActionKind::CreateTag => Self::CreateTag,
            ActionKind::Ask => Self::Ask,
            ActionKind::KeepDocuments => Self::KeepDocuments,
        }
    }
}

impl From<ActionName> for ActionKind {
    fn from(name: ActionName) -> Self {
        match name {
            ActionName::CreateItem => Self::CreateItem,
            ActionName::StartProcessing => Self::StartProcessing,
            ActionName::EditItem => Self::EditItem,
            ActionName::DisableItem => Self::DisableItem,
            ActionName::EnableItem => Self::EnableItem,
            ActionName::CreateTag => Self::CreateTag,
            ActionName::Ask => Self::Ask,
            ActionName::KeepDocuments => Self::KeepDocuments,
        }
    }
}

/// How the kind of a [`NotificationKind`] is written in the database. Failures
/// also have a [`ReasonName`].
#[derive(sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
enum NotificationName {
    Processed,
    ProcessingFailed,
    Searched,
    SearchFailed,
}

/// How a [`FailureReason`] is written in the database.
#[derive(sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
enum ReasonName {
    Scan,
    UnreadableDocuments,
    MissingDirectory,
    Embedder,
    Store,
}

impl From<FailureReason> for ReasonName {
    fn from(reason: FailureReason) -> Self {
        match reason {
            FailureReason::Scan => Self::Scan,
            FailureReason::UnreadableDocuments => Self::UnreadableDocuments,
            FailureReason::MissingDirectory => Self::MissingDirectory,
            FailureReason::Embedder => Self::Embedder,
            FailureReason::Store => Self::Store,
        }
    }
}

impl From<ReasonName> for FailureReason {
    fn from(name: ReasonName) -> Self {
        match name {
            ReasonName::Scan => Self::Scan,
            ReasonName::UnreadableDocuments => Self::UnreadableDocuments,
            ReasonName::MissingDirectory => Self::MissingDirectory,
            ReasonName::Embedder => Self::Embedder,
            ReasonName::Store => Self::Store,
        }
    }
}

/// How a [`TraceKind`] is written in the database. Failures also have a
/// [`ReasonName`].
#[derive(sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
enum TraceName {
    Started,
    Scanned,
    DocumentRegistered,
    DocumentUpdated,
    DocumentRenamed,
    DocumentRemoved,
    DocumentSkipped,
    Finished,
    Failed,
    Interrupted,
    QuerySent,
    QueryAnalyzed,
    Compared,
    Selected,
    SearchFailed,
    Cancelled,
}

/// How a [`TraceKind`] is written in the database.
fn trace_names(kind: TraceKind) -> (TraceName, Option<ReasonName>) {
    let name = match kind {
        TraceKind::Started => TraceName::Started,
        TraceKind::Scanned => TraceName::Scanned,
        TraceKind::DocumentRegistered => TraceName::DocumentRegistered,
        TraceKind::DocumentUpdated => TraceName::DocumentUpdated,
        TraceKind::DocumentRenamed => TraceName::DocumentRenamed,
        TraceKind::DocumentRemoved => TraceName::DocumentRemoved,
        TraceKind::DocumentSkipped => TraceName::DocumentSkipped,
        TraceKind::Finished => TraceName::Finished,
        TraceKind::Failed(reason) => return (TraceName::Failed, Some(reason.into())),
        TraceKind::Interrupted => TraceName::Interrupted,
        TraceKind::QuerySent => TraceName::QuerySent,
        TraceKind::QueryAnalyzed => TraceName::QueryAnalyzed,
        TraceKind::Compared => TraceName::Compared,
        TraceKind::Selected => TraceName::Selected,
        TraceKind::SearchFailed => TraceName::SearchFailed,
        TraceKind::Cancelled => TraceName::Cancelled,
    };
    (name, None)
}

/// The reverse of [`trace_names`]. The table makes sure that only failures have
/// a reason.
fn trace_kind(name: TraceName, reason: Option<ReasonName>) -> sqlx::Result<TraceKind> {
    Ok(match (name, reason) {
        (TraceName::Failed, Some(reason)) => TraceKind::Failed(reason.into()),
        (TraceName::Failed, None) | (_, Some(_)) => {
            return Err(sqlx::Error::Decode(
                "a step has a reason only if processing failed".into(),
            ));
        }
        (TraceName::Started, None) => TraceKind::Started,
        (TraceName::Scanned, None) => TraceKind::Scanned,
        (TraceName::DocumentRegistered, None) => TraceKind::DocumentRegistered,
        (TraceName::DocumentUpdated, None) => TraceKind::DocumentUpdated,
        (TraceName::DocumentRenamed, None) => TraceKind::DocumentRenamed,
        (TraceName::DocumentRemoved, None) => TraceKind::DocumentRemoved,
        (TraceName::DocumentSkipped, None) => TraceKind::DocumentSkipped,
        (TraceName::Finished, None) => TraceKind::Finished,
        (TraceName::Interrupted, None) => TraceKind::Interrupted,
        (TraceName::QuerySent, None) => TraceKind::QuerySent,
        (TraceName::QueryAnalyzed, None) => TraceKind::QueryAnalyzed,
        (TraceName::Compared, None) => TraceKind::Compared,
        (TraceName::Selected, None) => TraceKind::Selected,
        (TraceName::SearchFailed, None) => TraceKind::SearchFailed,
        (TraceName::Cancelled, None) => TraceKind::Cancelled,
    })
}

/// How a [`NotificationKind`] is written in the database.
fn notification_names(kind: NotificationKind) -> (NotificationName, Option<ReasonName>) {
    match kind {
        NotificationKind::Processed => (NotificationName::Processed, None),
        NotificationKind::ProcessingFailed(reason) => {
            (NotificationName::ProcessingFailed, Some(reason.into()))
        }
        NotificationKind::Searched => (NotificationName::Searched, None),
        NotificationKind::SearchFailed => (NotificationName::SearchFailed, None),
    }
}

/// The reverse of [`notification_names`]. The table makes sure that only failures
/// have a reason.
fn notification_kind(
    name: NotificationName,
    reason: Option<ReasonName>,
) -> sqlx::Result<NotificationKind> {
    Ok(match (name, reason) {
        (NotificationName::Processed, None) => NotificationKind::Processed,
        (NotificationName::ProcessingFailed, Some(reason)) => {
            NotificationKind::ProcessingFailed(reason.into())
        }
        (NotificationName::Searched, None) => NotificationKind::Searched,
        (NotificationName::SearchFailed, None) => NotificationKind::SearchFailed,
        _ => {
            return Err(sqlx::Error::Decode(
                "a notification has a reason only if processing failed".into(),
            ));
        }
    })
}

impl SqliteStore {
    /// Opens the user's own database.
    pub fn open_default() -> io::Result<Self> {
        Self::open(&default_path()?)
    }

    /// Opens the database at `path`, which is created if it doesn't exist.
    fn open(path: &Path) -> io::Result<Self> {
        let open = async {
            let mut connection = connect(path).await?;
            prepare(&mut connection).await?;
            Ok(connection)
        };
        let connection = block_on(open).map_err(|error| describe("open", path, error))?;
        Ok(Self {
            path: path.to_owned(),
            connection,
        })
    }

    fn setting<T: FromStr>(&mut self, name: &str) -> io::Result<Option<T>> {
        let value = block_on(load_setting(&mut self.connection, name))
            .map_err(|error| describe("read", &self.path, io_error(error)))?;
        // A value that can't be read is no reason not to start.
        Ok(value.and_then(|value| value.parse().ok()))
    }

    fn set_setting(&mut self, name: &str, value: impl ToString) -> io::Result<()> {
        let value = value.to_string();
        block_on(save_setting(&mut self.connection, name, Some(&value))).map_err(io_error)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::open(Path::new(":memory:")).unwrap()
    }

    /// Opens a database within `directory`.
    #[cfg(test)]
    pub fn open_at(directory: &Path) -> Self {
        Self::open(&directory.join("test.sqlite3")).unwrap()
    }

    /// A document with the approach of each of its chunks, if it's registered.
    #[cfg(test)]
    pub fn document(&mut self, path: &str, name: &str) -> Option<(Document, Vec<String>)> {
        let document = query_as(
            "SELECT id, hash, size, modified, file_hash, seen_at FROM documents
             WHERE directory_id = (SELECT id FROM directories WHERE path = ?) AND name = ?",
        )
        .bind(path)
        .bind(name)
        .fetch_optional(&mut self.connection);
        let (id, hash, size, modified, file_hash, seen_at): (i64, Vec<u8>, _, _, _, _) =
            block_on(document).unwrap()?;
        let file = FileColumns {
            size,
            modified,
            hash: file_hash,
            seen_at,
        };
        let file = file.state().unwrap();
        let chunks = query_as(
            "SELECT approach, start_byte, end_byte, embedding FROM chunks
             WHERE document_id = ? ORDER BY position",
        )
        .bind(id)
        .fetch_all(&mut self.connection);
        let chunks: Vec<(String, i64, i64, Vec<u8>)> = block_on(chunks).unwrap();
        let chunks = chunks.into_iter().map(|(approach, start, end, embedding)| {
            let (values, rest) = embedding.as_chunks();
            assert!(rest.is_empty());
            let chunk = Chunk {
                range: start.try_into().unwrap()..end.try_into().unwrap(),
                embedding: values.iter().copied().map(f32::from_le_bytes).collect(),
            };
            (chunk, approach)
        });
        let (chunks, approaches) = chunks.unzip();
        let name = name.to_owned();
        let document = Document {
            name,
            hash,
            file,
            chunks,
        };
        Some((document, approaches))
    }
}

impl Store for SqliteStore {
    fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
        block_on(async {
            let items = load_items(&mut self.connection).await?;
            let tags = load_tags(&mut self.connection).await?;
            Ok((items, tags))
        })
        .map_err(|error| describe("read", &self.path, io_error(error)))
    }

    fn add_item(&mut self, item: &ItemRecord, action: &Action) -> io::Result<ActionId> {
        block_on(insert_item(&mut self.connection, item, action)).map_err(io_error)
    }

    fn add_tag(&mut self, tag: &Tag, action: &Action) -> io::Result<ActionId> {
        block_on(insert_tag(&mut self.connection, tag, action)).map_err(io_error)
    }

    fn edit_item(
        &mut self,
        path: &str,
        title: &str,
        tags: &[String],
        action: &Action,
    ) -> io::Result<ActionId> {
        block_on(update_item(&mut self.connection, path, title, tags, action)).map_err(io_error)
    }

    fn set_status(
        &mut self,
        path: &str,
        status: Status,
        action: Option<&Action>,
    ) -> io::Result<Option<ActionId>> {
        block_on(update_status(&mut self.connection, path, status, action)).map_err(io_error)
    }

    fn set_mount_point(&mut self, path: &str, mount_point: Option<&str>) -> io::Result<()> {
        block_on(update_mount_point(&mut self.connection, path, mount_point)).map_err(io_error)
    }

    fn documents(&mut self, path: &str) -> io::Result<HashMap<String, Registered>> {
        block_on(load_documents(&mut self.connection, path)).map_err(io_error)
    }

    fn add_document(&mut self, path: &str, document: &Document, approach: &str) -> io::Result<()> {
        let connection = &mut self.connection;
        block_on(insert_document(connection, path, document, approach)).map_err(io_error)
    }

    fn replace_document(
        &mut self,
        path: &str,
        document: &Document,
        approach: &str,
    ) -> io::Result<()> {
        let connection = &mut self.connection;
        block_on(replace_document(connection, path, document, approach)).map_err(io_error)
    }

    fn rename_document(
        &mut self,
        path: &str,
        from: &str,
        to: &str,
        file: &FileState,
    ) -> io::Result<()> {
        let connection = &mut self.connection;
        block_on(rename_document(connection, path, from, to, file)).map_err(io_error)
    }

    fn confirm_files(&mut self, path: &str, files: &[(String, FileState)]) -> io::Result<()> {
        block_on(async {
            let mut transaction = self.connection.begin().await?;
            update_files(&mut transaction, path, files).await?;
            transaction.commit().await
        })
        .map_err(io_error)
    }

    fn keep_documents(
        &mut self,
        path: &str,
        files: &[(String, FileState)],
        action: &Action,
    ) -> io::Result<ActionId> {
        block_on(async {
            let mut transaction = self.connection.begin().await?;
            update_files(&mut transaction, path, files).await?;
            let id = insert_action(&mut transaction, action).await?;
            transaction.commit().await?;
            Ok(id)
        })
        .map_err(io_error)
    }

    fn remove_document(&mut self, path: &str, name: &str) -> io::Result<()> {
        block_on(delete_document(&mut self.connection, path, name)).map_err(io_error)
    }

    fn api_key(&mut self) -> io::Result<Option<String>> {
        block_on(load_setting(&mut self.connection, API_KEY_SETTING))
            .map_err(|error| describe("read", &self.path, io_error(error)))
    }

    fn set_api_key(&mut self, key: Option<&str>) -> io::Result<()> {
        // The key isn't encrypted, so don't save it where others can read it.
        if key.is_some() {
            make_private(&self.path)?;
        }
        block_on(save_setting(&mut self.connection, API_KEY_SETTING, key)).map_err(io_error)
    }

    fn parallel_embeds(&mut self) -> io::Result<Option<usize>> {
        self.setting(PARALLEL_EMBEDS_SETTING)
    }

    fn set_parallel_embeds(&mut self, limit: usize) -> io::Result<()> {
        self.set_setting(PARALLEL_EMBEDS_SETTING, limit)
    }

    fn result_limit(&mut self) -> io::Result<Option<usize>> {
        self.setting(RESULT_LIMIT_SETTING)
    }

    fn set_result_limit(&mut self, limit: usize) -> io::Result<()> {
        self.set_setting(RESULT_LIMIT_SETTING, limit)
    }

    fn add_query(
        &mut self,
        text: &str,
        created_at: Timestamp,
        found: &[DocumentMatch],
    ) -> io::Result<QueryId> {
        let connection = &mut self.connection;
        block_on(insert_query(connection, text, created_at, found)).map_err(io_error)
    }

    fn queries(&mut self, before: Option<QueryId>, limit: usize) -> io::Result<Vec<SavedQuery>> {
        block_on(load_queries(&mut self.connection, before, limit)).map_err(io_error)
    }

    fn query_documents(&mut self, id: QueryId) -> io::Result<Vec<DocumentMatch>> {
        block_on(load_query_documents(&mut self.connection, id)).map_err(io_error)
    }

    fn query_batch_size(&mut self) -> io::Result<Option<usize>> {
        self.setting(QUERY_BATCH_SIZE_SETTING)
    }

    fn set_query_batch_size(&mut self, size: usize) -> io::Result<()> {
        self.set_setting(QUERY_BATCH_SIZE_SETTING, size)
    }

    fn quit_on_close(&mut self) -> io::Result<Option<bool>> {
        self.setting(QUIT_ON_CLOSE_SETTING)
    }

    fn set_quit_on_close(&mut self, quit: bool) -> io::Result<()> {
        self.set_setting(QUIT_ON_CLOSE_SETTING, quit)
    }

    fn formats(&mut self) -> io::Result<Option<Formats>> {
        let names: Option<FormatNames> = self.setting(FORMATS_SETTING)?;
        Ok(names.map(|FormatNames(formats)| formats))
    }

    fn set_formats(&mut self, formats: Formats) -> io::Result<()> {
        self.set_setting(FORMATS_SETTING, FormatNames(formats))
    }

    fn add_action(&mut self, action: &Action) -> io::Result<ActionId> {
        block_on(insert_action(&mut self.connection, action)).map_err(io_error)
    }

    fn actions(&mut self, before: Option<ActionId>, limit: usize) -> io::Result<Vec<SavedAction>> {
        block_on(load_actions(&mut self.connection, before, limit)).map_err(io_error)
    }

    fn add_notification(&mut self, notification: &Notification) -> io::Result<NotificationId> {
        block_on(insert_notification(&mut self.connection, notification)).map_err(io_error)
    }

    fn notifications(
        &mut self,
        before: Option<NotificationId>,
        limit: usize,
    ) -> io::Result<Vec<SavedNotification>> {
        block_on(load_notifications(&mut self.connection, before, limit)).map_err(io_error)
    }

    fn remove_notification(&mut self, id: NotificationId) -> io::Result<()> {
        let removed = query("DELETE FROM notifications WHERE id = ?")
            .bind(id.0)
            .execute(&mut self.connection);
        block_on(removed).map(drop).map_err(io_error)
    }

    fn count_notifications(&mut self) -> io::Result<usize> {
        let count: (i64,) = block_on(
            query_as("SELECT COUNT(*) FROM notifications").fetch_one(&mut self.connection),
        )
        .map_err(io_error)?;
        usize::try_from(count.0).map_err(io::Error::other)
    }

    fn add_trace_events(&mut self, events: &[TraceEvent]) -> io::Result<()> {
        block_on(insert_trace_events(&mut self.connection, events)).map_err(io_error)
    }

    fn trace_events(&mut self, action: ActionId) -> io::Result<Vec<TraceEvent>> {
        block_on(load_trace_events(&mut self.connection, action)).map_err(io_error)
    }

    /// Uses a connection of its own, so that the window doesn't have to wait.
    fn chunks_job(&self, approach: &str) -> ChunksJob {
        let path = self.path.clone();
        let approach = approach.to_owned();
        Box::new(move |add| {
            block_on(read_chunks(&path, &approach, add))
                .map_err(|error| describe("read", &path, io_error(error)))
        })
    }
}

/// Lets only the user read the database at `path`. SQLite gives files that it
/// adds later the same permissions.
#[cfg(unix)]
fn make_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    const ONLY_USER: u32 = 0o600;
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::set_permissions(file, fs::Permissions::from_mode(ONLY_USER)) {
            // Databases in memory have no files, and the others may not exist.
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// The user's data folder is already private on Windows.
#[cfg(not(unix))]
fn make_private(_: &Path) -> io::Result<()> {
    Ok(())
}

async fn load_setting(
    connection: &mut SqliteConnection,
    name: &str,
) -> sqlx::Result<Option<String>> {
    query_scalar("SELECT value FROM settings WHERE name = ?")
        .bind(name)
        .fetch_optional(connection)
        .await
}

/// Removes the setting if there is no `value`.
async fn save_setting(
    connection: &mut SqliteConnection,
    name: &str,
    value: Option<&str>,
) -> sqlx::Result<()> {
    let change = match value {
        Some(value) => query(
            "INSERT INTO settings (name, value) VALUES (?, ?)
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        )
        .bind(name)
        .bind(value),
        None => query("DELETE FROM settings WHERE name = ?").bind(name),
    };
    change.execute(connection).await?;
    Ok(())
}

async fn load_items(connection: &mut SqliteConnection) -> sqlx::Result<Vec<ItemRecord>> {
    let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
    let links: Vec<(i64, String)> = query_as(
        "SELECT directory_tags.directory_id, tags.name FROM directory_tags
         JOIN tags ON tags.id = directory_tags.tag_id
         ORDER BY directory_tags.position",
    )
    .fetch_all(&mut *connection)
    .await?;
    for (id, tag) in links {
        tags.entry(id).or_default().push(tag);
    }

    let mut document_counts: HashMap<i64, i64> =
        query_as("SELECT directory_id, count(*) FROM documents GROUP BY directory_id")
            .fetch_all(&mut *connection)
            .await?
            .into_iter()
            .collect();

    let directories: Vec<(i64, String, String, StatusName, i64, Option<String>)> = query_as(
        "SELECT id, title, path, status, created_at, mount_point FROM directories
         ORDER BY id DESC",
    )
    .fetch_all(connection)
    .await?;
    directories
        .into_iter()
        .map(|(id, title, path, status, created_at, mount_point)| {
            let document_count = document_counts.remove(&id).unwrap_or_default();
            Ok(ItemRecord {
                title,
                path,
                tags: tags.remove(&id).unwrap_or_default(),
                created_at: timestamp(created_at)?,
                status: status.into(),
                document_count: count(document_count)?,
                mount_point,
            })
        })
        .collect()
}

async fn load_tags(connection: &mut SqliteConnection) -> sqlx::Result<Vec<Tag>> {
    let tags: Vec<(String, String, u32)> =
        query_as("SELECT name, description, color FROM tags ORDER BY id")
            .fetch_all(connection)
            .await?;
    let tags = tags.into_iter().map(|(name, description, color)| Tag {
        name,
        description,
        color: Color(color),
    });
    Ok(tags.collect())
}

async fn insert_item(
    connection: &mut SqliteConnection,
    item: &ItemRecord,
    action: &Action,
) -> sqlx::Result<ActionId> {
    let created_at = nanoseconds(item.created_at)?;

    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    let id = query(
        "INSERT INTO directories (title, path, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(item.title.as_str())
    .bind(item.path.as_str())
    .bind(StatusName::from(item.status))
    .bind(created_at)
    .bind(created_at)
    .execute(&mut *transaction)
    .await?
    .last_insert_rowid();
    link_tags(&mut transaction, id, &item.tags).await?;
    let action = insert_action(&mut transaction, action).await?;
    transaction.commit().await?;
    Ok(action)
}

async fn update_item(
    connection: &mut SqliteConnection,
    path: &str,
    title: &str,
    tags: &[String],
    action: &Action,
) -> sqlx::Result<ActionId> {
    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    let id: i64 = query_scalar(
        "UPDATE directories SET title = ?, updated_at = ? WHERE path = ? RETURNING id",
    )
    .bind(title)
    .bind(nanoseconds(Timestamp::now())?)
    .bind(path)
    .fetch_one(&mut *transaction)
    .await?;
    query("DELETE FROM directory_tags WHERE directory_id = ?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    link_tags(&mut transaction, id, tags).await?;
    let action = insert_action(&mut transaction, action).await?;
    transaction.commit().await?;
    Ok(action)
}

/// Gives `tags` to a directory that has none.
async fn link_tags(
    connection: &mut SqliteConnection,
    directory_id: i64,
    tags: &[String],
) -> sqlx::Result<()> {
    for (position, tag) in tags.iter().enumerate() {
        // Without such a tag, its id is null and the insertion fails.
        query(
            "INSERT INTO directory_tags (directory_id, tag_id, position)
             VALUES (?, (SELECT id FROM tags WHERE name = ?), ?)",
        )
        .bind(directory_id)
        .bind(tag.as_str())
        .bind(position as i64)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

async fn insert_tag(
    connection: &mut SqliteConnection,
    tag: &Tag,
    action: &Action,
) -> sqlx::Result<ActionId> {
    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    query("INSERT INTO tags (name, description, color) VALUES (?, ?, ?)")
        .bind(tag.name.as_str())
        .bind(tag.description.as_str())
        .bind(tag.color.0)
        .execute(&mut *transaction)
        .await?;
    let action = insert_action(&mut transaction, action).await?;
    transaction.commit().await?;
    Ok(action)
}

async fn update_status(
    connection: &mut SqliteConnection,
    path: &str,
    status: Status,
    action: Option<&Action>,
) -> sqlx::Result<Option<ActionId>> {
    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    let id: i64 = query_scalar(
        "UPDATE directories SET status = ?, updated_at = ? WHERE path = ? RETURNING id",
    )
    .bind(StatusName::from(status))
    .bind(nanoseconds(Timestamp::now())?)
    .bind(path)
    .fetch_one(&mut *transaction)
    .await?;
    if status == Status::Disabled {
        query("DELETE FROM documents WHERE directory_id = ?")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        query("UPDATE directories SET mount_point = NULL WHERE id = ?")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
    }
    let action = match action {
        Some(action) => Some(insert_action(&mut transaction, action).await?),
        None => None,
    };
    transaction.commit().await?;
    Ok(action)
}

async fn update_mount_point(
    connection: &mut SqliteConnection,
    path: &str,
    mount_point: Option<&str>,
) -> sqlx::Result<()> {
    let result = query("UPDATE directories SET mount_point = ? WHERE path = ?")
        .bind(mount_point)
        .bind(path)
        .execute(connection)
        .await?;
    if result.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

async fn load_documents(
    connection: &mut SqliteConnection,
    path: &str,
) -> sqlx::Result<HashMap<String, Registered>> {
    type Row = (
        String,
        Vec<u8>,
        Option<i64>,
        Option<i64>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let rows: Vec<Row> = query_as(
        "SELECT name, hash, size, modified, file_hash, seen_at FROM documents
         WHERE directory_id = (SELECT id FROM directories WHERE path = ?)",
    )
    .bind(path)
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|(name, hash, size, modified, file_hash, seen_at)| {
            let file = FileColumns {
                size,
                modified,
                hash: file_hash,
                seen_at,
            };
            let file = file.state()?;
            let found_modified = None;
            Ok((
                name,
                Registered {
                    hash,
                    file,
                    found_modified,
                },
            ))
        })
        .collect()
}

async fn insert_document(
    connection: &mut SqliteConnection,
    path: &str,
    document: &Document,
    approach: &str,
) -> sqlx::Result<()> {
    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    if insert_document_with(&mut transaction, path, document, approach).await? {
        transaction.commit().await?;
    }
    Ok(())
}

async fn replace_document(
    connection: &mut SqliteConnection,
    path: &str,
    document: &Document,
    approach: &str,
) -> sqlx::Result<()> {
    let mut transaction = connection.begin().await?;
    delete_document(&mut transaction, path, &document.name).await?;
    insert_document_with(&mut transaction, path, document, approach).await?;
    transaction.commit().await
}

/// Returns whether the document was inserted, which it isn't if there is already
/// one with its name.
async fn insert_document_with(
    transaction: &mut SqliteConnection,
    path: &str,
    document: &Document,
    approach: &str,
) -> sqlx::Result<bool> {
    // Without such a directory, its id is null and the insertion fails.
    let file = FileColumns::of(document.file.as_ref())?;
    let id: Option<i64> = query_scalar(
        "INSERT INTO documents
         (directory_id, name, hash, size, modified, file_hash, seen_at)
         VALUES ((SELECT id FROM directories WHERE path = ?), ?, ?, ?, ?, ?, ?)
         ON CONFLICT (directory_id, name) DO NOTHING
         RETURNING id",
    )
    .bind(path)
    .bind(document.name.as_str())
    .bind(document.hash.as_slice())
    .bind(file.size)
    .bind(file.modified)
    .bind(file.hash)
    .bind(file.seen_at)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(id) = id else {
        // Another instance has registered the document already.
        return Ok(false);
    };
    for (position, chunk) in document.chunks.iter().enumerate() {
        let values = chunk.embedding.iter();
        let embedding: Vec<u8> = values.flat_map(|value| value.to_le_bytes()).collect();
        query(
            "INSERT INTO chunks
             (document_id, approach, position, start_byte, end_byte, embedding)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(approach)
        .bind(position as i64)
        .bind(chunk.range.start as i64)
        .bind(chunk.range.end as i64)
        .bind(embedding)
        .execute(&mut *transaction)
        .await?;
    }
    Ok(true)
}

async fn rename_document(
    connection: &mut SqliteConnection,
    path: &str,
    from: &str,
    to: &str,
    file: &FileState,
) -> sqlx::Result<()> {
    let file = FileColumns::of(Some(file))?;
    let mut transaction = connection.begin().await?;
    let registered: Option<i64> = query_scalar(
        "SELECT 1 FROM documents
         WHERE directory_id = (SELECT id FROM directories WHERE path = ?) AND name = ?",
    )
    .bind(path)
    .bind(to)
    .fetch_optional(&mut *transaction)
    .await?;
    if registered.is_some() {
        // Another instance has registered it already.
        delete_document(&mut transaction, path, from).await?;
        return transaction.commit().await;
    }
    query(
        "UPDATE documents SET name = ?, size = ?, modified = ?, file_hash = ?, seen_at = ?
         WHERE directory_id = (SELECT id FROM directories WHERE path = ?) AND name = ?",
    )
    .bind(to)
    .bind(file.size)
    .bind(file.modified)
    .bind(file.hash)
    .bind(file.seen_at)
    .bind(path)
    .bind(from)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await
}

/// Within a transaction, so that either all of them are saved or none are.
async fn update_files(
    transaction: &mut SqliteConnection,
    path: &str,
    files: &[(String, FileState)],
) -> sqlx::Result<()> {
    for (name, file) in files {
        let file = FileColumns::of(Some(file))?;
        query(
            "UPDATE documents SET size = ?, modified = ?, file_hash = ?, seen_at = ?
             WHERE directory_id = (SELECT id FROM directories WHERE path = ?) AND name = ?",
        )
        .bind(file.size)
        .bind(file.modified)
        .bind(file.hash)
        .bind(file.seen_at)
        .bind(path)
        .bind(name)
        .execute(&mut *transaction)
        .await?;
    }
    Ok(())
}

/// Calls `add` with each chunk in the database at `path` that was embedded with
/// `approach`.
async fn read_chunks(
    path: &Path,
    approach: &str,
    add: &mut dyn FnMut(SavedChunk),
) -> sqlx::Result<()> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let mut chunks = query_as::<_, (String, String, Vec<u8>)>(CHUNKS_QUERY)
        .bind(approach)
        .fetch(&mut connection);
    while let Some((path, name, embedding)) = chunks.try_next().await? {
        let (values, _) = embedding.as_chunks();
        let embedding: Vec<f32> = values.iter().copied().map(f32::from_le_bytes).collect();
        add(SavedChunk {
            path: &path,
            name: &name,
            embedding: &embedding,
        });
    }
    Ok(())
}

/// Its chunks are deleted with it.
async fn delete_document(
    connection: &mut SqliteConnection,
    path: &str,
    name: &str,
) -> sqlx::Result<()> {
    query(
        "DELETE FROM documents
         WHERE directory_id = (SELECT id FROM directories WHERE path = ?) AND name = ?",
    )
    .bind(path)
    .bind(name)
    .execute(connection)
    .await?;
    Ok(())
}

async fn insert_query(
    connection: &mut SqliteConnection,
    text: &str,
    created_at: Timestamp,
    found: &[DocumentMatch],
) -> sqlx::Result<QueryId> {
    // Rolled back when dropped without a commit.
    let mut transaction = connection.begin().await?;
    let id = query("INSERT INTO queries (text, created_at) VALUES (?, ?)")
        .bind(text)
        .bind(nanoseconds(created_at)?)
        .execute(&mut *transaction)
        .await?
        .last_insert_rowid();
    for (position, document) in found.iter().enumerate() {
        // Without such a directory, its id is null and the insertion fails.
        query(
            "INSERT INTO query_documents
             (query_id, position, directory_id, name, score, matching_chunks, chunk_count)
             VALUES (?, ?, (SELECT id FROM directories WHERE path = ?), ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(position as i64)
        .bind(document.directory.as_str())
        .bind(document.name.as_str())
        .bind(document.score)
        .bind(document.matching_chunks as i64)
        .bind(document.chunk_count as i64)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(QueryId(id))
}

async fn load_queries(
    connection: &mut SqliteConnection,
    before: Option<QueryId>,
    limit: usize,
) -> sqlx::Result<Vec<SavedQuery>> {
    let queries: Vec<(i64, String, i64, i64)> = query_as(
        "SELECT id, text, created_at,
             (SELECT count(*) FROM query_documents WHERE query_id = queries.id)
         FROM queries
         WHERE id < ?
         ORDER BY id DESC
         LIMIT ?",
    )
    .bind(before.map_or(i64::MAX, |before| before.0))
    .bind(limit as i64)
    .fetch_all(connection)
    .await?;
    let queries = queries.into_iter();
    queries
        .map(|(id, text, created_at, document_count)| {
            Ok(SavedQuery {
                id: QueryId(id),
                text,
                created_at: timestamp(created_at)?,
                document_count: count(document_count)?,
            })
        })
        .collect()
}

async fn load_query_documents(
    connection: &mut SqliteConnection,
    id: QueryId,
) -> sqlx::Result<Vec<DocumentMatch>> {
    let documents: Vec<(String, String, f32, i64, i64)> = query_as(
        "SELECT directories.path, query_documents.name, score, matching_chunks, chunk_count
         FROM query_documents
         JOIN directories ON directories.id = query_documents.directory_id
         WHERE query_id = ?
         ORDER BY position",
    )
    .bind(id.0)
    .fetch_all(connection)
    .await?;
    let documents = documents.into_iter();
    documents
        .map(|(directory, name, score, matching_chunks, chunk_count)| {
            Ok(DocumentMatch {
                directory,
                name,
                score,
                matching_chunks: count(matching_chunks)?,
                chunk_count: count(chunk_count)?,
            })
        })
        .collect()
}

async fn insert_action(
    connection: &mut SqliteConnection,
    action: &Action,
) -> sqlx::Result<ActionId> {
    let result = query("INSERT INTO actions (kind, name, path, created_at) VALUES (?, ?, ?, ?)")
        .bind(ActionName::from(action.kind))
        .bind(action.name.as_str())
        .bind(action.path.as_deref())
        .bind(nanoseconds(action.created_at)?)
        .execute(connection)
        .await?;
    Ok(ActionId(result.last_insert_rowid()))
}

async fn load_actions(
    connection: &mut SqliteConnection,
    before: Option<ActionId>,
    limit: usize,
) -> sqlx::Result<Vec<SavedAction>> {
    let actions: Vec<(i64, ActionName, String, Option<String>, i64)> = query_as(
        "SELECT id, kind, name, path, created_at FROM actions
         WHERE id < ?
         ORDER BY id DESC
         LIMIT ?",
    )
    .bind(before.map_or(i64::MAX, |before| before.0))
    .bind(limit as i64)
    .fetch_all(connection)
    .await?;
    let actions = actions.into_iter();
    actions
        .map(|(id, kind, name, path, created_at)| {
            Ok(SavedAction {
                id: ActionId(id),
                action: Action {
                    kind: kind.into(),
                    name,
                    path,
                    created_at: timestamp(created_at)?,
                },
            })
        })
        .collect()
}

async fn insert_notification(
    connection: &mut SqliteConnection,
    notification: &Notification,
) -> sqlx::Result<NotificationId> {
    let (kind, reason) = notification_names(notification.kind);
    let result = query(
        "INSERT INTO notifications (kind, reason, message, action_id, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(kind)
    .bind(reason)
    .bind(notification.message.as_str())
    .bind(notification.action.map(|action| action.0))
    .bind(nanoseconds(notification.created_at)?)
    .execute(connection)
    .await?;
    Ok(NotificationId(result.last_insert_rowid()))
}

async fn load_notifications(
    connection: &mut SqliteConnection,
    before: Option<NotificationId>,
    limit: usize,
) -> sqlx::Result<Vec<SavedNotification>> {
    type Row = (
        i64,
        NotificationName,
        Option<ReasonName>,
        String,
        Option<i64>,
        i64,
    );
    let notifications: Vec<Row> = query_as(
        "SELECT id, kind, reason, message, action_id, created_at FROM notifications
         WHERE id < ?
         ORDER BY id DESC
         LIMIT ?",
    )
    .bind(before.map_or(i64::MAX, |before| before.0))
    .bind(limit as i64)
    .fetch_all(connection)
    .await?;
    let notifications = notifications.into_iter();
    notifications
        .map(|(id, kind, reason, message, action, created_at)| {
            Ok(SavedNotification {
                id: NotificationId(id),
                notification: Notification {
                    kind: notification_kind(kind, reason)?,
                    message,
                    action: action.map(ActionId),
                    created_at: timestamp(created_at)?,
                },
            })
        })
        .collect()
}

async fn insert_trace_events(
    connection: &mut SqliteConnection,
    events: &[TraceEvent],
) -> sqlx::Result<()> {
    let mut transaction = connection.begin().await?;
    for event in events {
        let (kind, reason) = trace_names(event.kind);
        query(
            "INSERT INTO trace_events (action_id, kind, reason, message, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(event.action.0)
        .bind(kind)
        .bind(reason)
        .bind(event.message.as_str())
        .bind(nanoseconds(event.created_at)?)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await
}

async fn load_trace_events(
    connection: &mut SqliteConnection,
    action: ActionId,
) -> sqlx::Result<Vec<TraceEvent>> {
    let events: Vec<(TraceName, Option<ReasonName>, String, i64)> = query_as(
        "SELECT kind, reason, message, created_at FROM trace_events
         WHERE action_id = ?
         ORDER BY id",
    )
    .bind(action.0)
    .fetch_all(connection)
    .await?;
    let events = events.into_iter();
    events
        .map(|(kind, reason, message, created_at)| {
            Ok(TraceEvent {
                action,
                kind: trace_kind(kind, reason)?,
                message,
                created_at: timestamp(created_at)?,
            })
        })
        .collect()
}

fn count(value: i64) -> sqlx::Result<usize> {
    usize::try_from(value).map_err(|error| sqlx::Error::Decode(error.into()))
}

/// The reverse of [`nanoseconds`].
fn timestamp(nanoseconds: i64) -> sqlx::Result<Timestamp> {
    Timestamp::from_nanosecond(nanoseconds.into())
        .map_err(|error| sqlx::Error::Decode(error.into()))
}

/// How a [`FileState`] is kept in the `documents` table, where all of it may be
/// null.
struct FileColumns {
    size: Option<i64>,
    modified: Option<i64>,
    hash: Option<Vec<u8>>,
    seen_at: Option<i64>,
}

impl FileColumns {
    fn of(file: Option<&FileState>) -> sqlx::Result<Self> {
        let Some(file) = file else {
            return Ok(Self {
                size: None,
                modified: None,
                hash: None,
                seen_at: None,
            });
        };
        let size = i64::try_from(file.stamp.size);
        Ok(Self {
            size: Some(size.map_err(|error| sqlx::Error::Encode(error.into()))?),
            modified: Some(nanoseconds(file.stamp.modified)?),
            hash: Some(file.hash.clone()),
            seen_at: Some(nanoseconds(file.seen_at)?),
        })
    }

    /// The state, unless any of it is missing.
    fn state(self) -> sqlx::Result<Option<FileState>> {
        let (Some(size), Some(modified), Some(hash), Some(seen_at)) =
            (self.size, self.modified, self.hash, self.seen_at)
        else {
            return Ok(None);
        };
        let size = u64::try_from(size).map_err(|error| sqlx::Error::Decode(error.into()))?;
        Ok(Some(FileState {
            stamp: FileStamp {
                size,
                modified: timestamp(modified)?,
            },
            hash,
            seen_at: timestamp(seen_at)?,
        }))
    }
}

/// The unit in which the database keeps times.
fn nanoseconds(timestamp: Timestamp) -> sqlx::Result<i64> {
    i64::try_from(timestamp.as_nanosecond()).map_err(|error| sqlx::Error::Encode(error.into()))
}

pub fn default_data_dir() -> io::Result<PathBuf> {
    default_path().map(|path| {
        path.parent()
            .expect("database path has a parent")
            .to_owned()
    })
}

fn default_path() -> io::Result<PathBuf> {
    dirs::data_dir()
        .map(|directory| directory.join(DATABASE_PATH))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no user data folder"))
}

async fn connect(path: &Path) -> io::Result<SqliteConnection> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        // Otherwise a removed API key could still be read in the file.
        .pragma("secure_delete", "ON");
    SqliteConnection::connect_with(&options)
        .await
        .map_err(io_error)
}

/// Gets a database ready for use by the app.
async fn prepare(connection: &mut SqliteConnection) -> io::Result<()> {
    // Migrations still wait for the default time, as another instance may be
    // running them.
    migrate(connection, Direction::Up).await?;
    save_quickly(connection).await.map_err(io_error)?;
    let milliseconds = BUSY_TIMEOUT.as_millis();
    let set_timeout = format!("PRAGMA busy_timeout = {milliseconds}");
    query(AssertSqlSafe(set_timeout))
        .execute(connection)
        .await
        .map_err(io_error)?;
    Ok(())
}

/// Makes saving over a hundred times faster by not waiting for the disk, as each
/// document is saved by itself while the window waits. Nothing is lost if the
/// app crashes, but the last changes can be if the computer does.
async fn save_quickly(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    let start = Instant::now();
    while let Err(error) = query("PRAGMA journal_mode = WAL")
        .execute(&mut *connection)
        .await
    {
        if start.elapsed() > JOURNAL_TIMEOUT {
            return Err(error);
        }
        smol::Timer::after(JOURNAL_RETRY_INTERVAL).await;
    }
    query("PRAGMA synchronous = NORMAL")
        .execute(connection)
        .await?;
    Ok(())
}

/// Migrates the user's own database without opening the app, and returns its
/// new version.
pub fn migrate_default(direction: Direction) -> io::Result<i64> {
    migrate_file(&default_path()?, direction)
}

fn migrate_file(path: &Path, direction: Direction) -> io::Result<i64> {
    let migrate = async {
        // Don't create a database only to find nothing to undo.
        if direction == Direction::Down {
            fs::metadata(path)?;
        }
        migrate(&mut connect(path).await?, direction).await
    };
    block_on(migrate).map_err(|error| describe("migrate", path, error))
}

/// Returns the new version, which is that of the last migration applied.
async fn migrate(connection: &mut SqliteConnection, direction: Direction) -> io::Result<i64> {
    // Tables can only be replaced while foreign keys aren't enforced, which
    // can't be changed within a transaction.
    query("PRAGMA foreign_keys = OFF")
        .execute(&mut *connection)
        .await
        .map_err(io_error)?;

    // sqlx doesn't lock SQLite databases. Starting to write right away makes
    // other instances wait here until this one is done.
    let mut transaction = connection
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(io_error)?;
    adopt(&mut transaction).await?;
    match direction {
        Direction::Up => MIGRATOR.run(&mut *transaction).await,
        Direction::Down => {
            let versions = applied_versions(&mut transaction).await?;
            let [others @ .., _] = versions.as_slice() else {
                return Err(io::Error::other("there are no migrations to undo"));
            };
            let target = others.last().copied().unwrap_or_default();
            MIGRATOR.undo(&mut *transaction, target).await
        }
    }
    .map_err(migration_error)?;

    let broken_link = query("PRAGMA foreign_key_check")
        .fetch_optional(&mut *transaction)
        .await
        .map_err(io_error)?;
    if broken_link.is_some() {
        return Err(io::Error::other("a migration would break links in it"));
    }
    let versions = applied_versions(&mut transaction).await?;
    transaction.commit().await.map_err(io_error)?;

    query("PRAGMA foreign_keys = ON")
        .execute(connection)
        .await
        .map_err(io_error)?;
    Ok(versions.last().copied().unwrap_or_default())
}

/// Starts the migration history. Before the app used sqlx, databases only had
/// the number of migrations applied, in `user_version`.
async fn adopt(connection: &mut SqliteConnection) -> io::Result<()> {
    let has_history: bool =
        query_scalar("SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = '_sqlx_migrations')")
            .fetch_one(&mut *connection)
            .await
            .map_err(io_error)?;
    if has_history {
        return Ok(());
    }

    let applied: i64 = query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .map_err(io_error)?;
    // Records these migrations without running them.
    MIGRATOR
        .skip(connection, Some(applied))
        .await
        .map_err(migration_error)
}

/// In ascending order.
async fn applied_versions(connection: &mut SqliteConnection) -> io::Result<Vec<i64>> {
    query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
        .fetch_all(connection)
        .await
        .map_err(io_error)
}

/// Adds what was being done, and to which database.
fn describe(action: &str, path: &Path, error: io::Error) -> io::Error {
    let path = path.display();
    let message = format!("Couldn't {action} the database at {path}: {error}");
    io::Error::new(error.kind(), message)
}

/// Leaves out the parts of the message that don't help the user.
fn io_error(error: sqlx::Error) -> io::Error {
    match error {
        sqlx::Error::Database(error) => io::Error::other(error.message().to_owned()),
        sqlx::Error::Io(error) => error,
        error => io::Error::other(error),
    }
}

fn migration_error(error: MigrateError) -> io::Error {
    match error {
        MigrateError::Execute(error) | MigrateError::ExecuteMigration(error, _) => io_error(error),
        MigrateError::VersionMissing(_) => {
            io::Error::other("it was last used by a newer version of the app")
        }
        error => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread};

    use sqlx::Executor;

    use super::*;
    use crate::domain::TraceStep;

    fn item(path: &'static str, tags: &[&'static str], status: Status) -> ItemRecord {
        ItemRecord {
            title: "Title".into(),
            path: path.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            created_at: "2026-12-27T07:21:20.043971094Z".parse().unwrap(),
            status,
            document_count: 0,
            mount_point: None,
        }
    }

    fn tag(name: &'static str, color: u32) -> Tag {
        Tag {
            name: name.into(),
            description: "Description".into(),
            color: Color::from_rgb(color),
        }
    }

    /// A document without any chunks.
    fn document(name: &str) -> Document {
        Document {
            name: name.into(),
            ..Document::default()
        }
    }

    fn execute(connection: &mut SqliteConnection, sql: impl Into<String>) -> sqlx::Result<()> {
        block_on(connection.execute(AssertSqlSafe(sql.into()))).map(drop)
    }

    fn empty_database() -> SqliteConnection {
        block_on(connect(Path::new(":memory:"))).unwrap()
    }

    fn latest_version() -> i64 {
        MIGRATOR.iter().map(|m| m.version).max().unwrap()
    }

    /// The definitions of all tables, apart from the quotes added by renaming.
    fn schema(connection: &mut SqliteConnection) -> Vec<String> {
        let sql = "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name";
        let tables: Vec<String> = block_on(query_scalar(sql).fetch_all(connection)).unwrap();
        tables.iter().map(|sql| sql.replace('"', "")).collect()
    }

    #[test]
    fn everything_survives_reopening() {
        let directory = tempfile::tempdir().unwrap();
        // The app's own folder doesn't exist on the first start either.
        let path = directory.path().join("app/test.sqlite3");

        // Not in alphabetical order, to tell it from the order of insertion.
        let tags = [tag("c", 0x010203), tag("a", 0xfefdfc), tag("b", 0x89dceb)];
        let items = [
            item("/a", &["b", "c", "a"], Status::Enabled),
            item("/c", &["a"], Status::Idle),
            item("/b", &[], Status::Disabled),
        ];
        let mut store = SqliteStore::open(&path).unwrap();
        for tag in &tags {
            store.add_tag(tag, &Action::example()).unwrap();
        }
        for item in items.iter().rev() {
            store.add_item(item, &Action::example()).unwrap();
        }
        drop(store);

        let (loaded_items, loaded_tags) = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(loaded_items, items);
        assert_eq!(loaded_tags, tags);
    }

    #[test]
    fn api_keys_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        for key in [Some("first"), Some("second"), None, None] {
            let mut store = SqliteStore::open_at(directory.path());
            store.set_api_key(key).unwrap();
            drop(store);
            let saved = SqliteStore::open_at(directory.path()).api_key().unwrap();
            assert_eq!(saved.as_deref(), key);
        }
    }

    #[test]
    fn formats_are_saved_by_name_and_unknown_names_are_ignored() {
        let all = [Format::Pdf, Format::Xlsx, Format::Docx]
            .into_iter()
            .fold(Formats::default(), |formats, format| {
                formats.with(format, true)
            });
        assert_eq!(FormatNames(all).to_string(), "pdf,xlsx,docx");
        assert_eq!(FormatNames(Formats::default()).to_string(), "");
        for formats in [all, Formats::default().with(Format::Docx, true)] {
            let FormatNames(read) = FormatNames(formats).to_string().parse().unwrap();
            assert_eq!(read, formats);
        }
        let FormatNames(read) = "pdf,pptx".parse().unwrap();
        assert_eq!(read, Formats::default().with(Format::Pdf, true));

        let mut store = SqliteStore::in_memory();
        assert_eq!(store.formats().unwrap(), None);
        store.set_formats(Formats::default()).unwrap();
        assert_eq!(store.formats().unwrap(), Some(Formats::default()));
        // A value from a later version keeps the formats this one knows.
        store.set_setting(FORMATS_SETTING, "pdf,pptx").unwrap();
        let pdf = Formats::default().with(Format::Pdf, true);
        assert_eq!(store.formats().unwrap(), Some(pdf));
    }

    #[test]
    fn result_limits_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let open = || SqliteStore::open_at(directory.path());
        assert_eq!(open().result_limit().unwrap(), None);
        for limit in [5, 20] {
            open().set_result_limit(limit).unwrap();
            assert_eq!(open().result_limit().unwrap(), Some(limit));
        }
        let change = "UPDATE settings SET value = 'many'";
        execute(&mut open().connection, change).unwrap();
        assert_eq!(open().result_limit().unwrap(), None);
    }

    #[test]
    fn history_survives_reopening_and_disabling_its_items() {
        let directory = tempfile::tempdir().unwrap();
        let open = || SqliteStore::open_at(directory.path());
        let found = |name: &str, score| DocumentMatch {
            directory: "/a".into(),
            name: name.into(),
            score,
            matching_chunks: 1,
            chunk_count: 2,
        };
        let found = [found("2.md", 0.9), found("1.md", 0.1)];
        let sent = "2026-12-27T07:21:20.043971094Z".parse().unwrap();
        let mut store = open();
        store
            .add_item(&item("/a", &[], Status::Enabled), &Action::example())
            .unwrap();
        store.add_document("/a", &document("1.md"), "").unwrap();
        let id = store.add_query("cat", sent, &found).unwrap();
        store.set_query_batch_size(20).unwrap();
        store.set_status("/a", Status::Disabled, None).unwrap();
        drop(store);

        let mut store = open();
        let saved = SavedQuery {
            id,
            text: "cat".into(),
            created_at: sent,
            document_count: 2,
        };
        assert_eq!(store.queries(None, 10).unwrap(), [saved]);
        assert_eq!(store.query_documents(id).unwrap(), found);
        assert_eq!(store.query_batch_size().unwrap(), Some(20));
    }

    #[test]
    fn actions_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let open = || SqliteStore::open_at(directory.path());
        let kinds = [
            ActionKind::CreateItem,
            ActionKind::StartProcessing,
            ActionKind::EditItem,
            ActionKind::DisableItem,
            ActionKind::EnableItem,
            ActionKind::CreateTag,
            ActionKind::Ask,
        ];
        let mut store = open();
        let mut saved = kinds.map(|kind| {
            let action = Action {
                kind,
                path: Some("/a".into()),
                created_at: "2026-12-27T07:21:20.043971094Z".parse().unwrap(),
                ..Action::example()
            };
            let id = store.add_action(&action).unwrap();
            SavedAction { id, action }
        });
        drop(store);
        saved.reverse();
        assert_eq!(open().actions(None, 10).unwrap(), saved);
    }

    #[test]
    fn notifications_survive_reopening_until_they_are_removed() {
        use crate::domain::FailureReason::*;

        let directory = tempfile::tempdir().unwrap();
        let open = || SqliteStore::open_at(directory.path());
        let kinds = [
            NotificationKind::Processed,
            NotificationKind::ProcessingFailed(Scan),
            NotificationKind::ProcessingFailed(UnreadableDocuments),
            NotificationKind::ProcessingFailed(MissingDirectory),
            NotificationKind::ProcessingFailed(Embedder),
            NotificationKind::ProcessingFailed(Store),
            NotificationKind::Searched,
            NotificationKind::SearchFailed,
        ];
        let mut store = open();
        let action = store.add_action(&Action::example()).unwrap();
        let mut saved: Vec<_> = kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| {
                let notification = Notification {
                    kind,
                    // Both with and without an action.
                    action: (index % 2 == 0).then_some(action),
                    created_at: "2026-12-27T07:21:20.043971094Z".parse().unwrap(),
                    ..Notification::example()
                };
                let id = store.add_notification(&notification).unwrap();
                SavedNotification { id, notification }
            })
            .collect();
        drop(store);
        saved.reverse();
        let mut store = open();
        assert_eq!(store.notifications(None, 10).unwrap(), saved);

        let removed = saved.remove(1);
        store.remove_notification(removed.id).unwrap();
        // Removing it again changes nothing.
        store.remove_notification(removed.id).unwrap();
        assert_eq!(store.notifications(None, 10).unwrap(), saved);
        let older = store.notifications(Some(saved[1].id), 2).unwrap();
        assert_eq!(older, saved[2..4]);
    }

    #[test]
    fn changes_are_not_saved_without_their_action() {
        let mut store = SqliteStore::in_memory();
        store.add_tag(&tag("a", 0), &Action::example()).unwrap();
        let saved = item("/a", &["a"], Status::Idle);
        store.add_item(&saved, &Action::example()).unwrap();
        store.add_document("/a", &document("1.md"), "").unwrap();
        let before = store.load().unwrap();
        execute(&mut store.connection, "ALTER TABLE actions RENAME TO moved").unwrap();

        let action = Action::example();
        assert!(store.add_tag(&tag("b", 0), &action).is_err());
        let other = item("/b", &["a"], Status::Idle);
        assert!(store.add_item(&other, &action).is_err());
        assert!(store.edit_item("/a", "New", &[], &action).is_err());
        let disabled = store.set_status("/a", Status::Disabled, Some(&action));
        assert!(disabled.is_err());
        assert_eq!(store.load().unwrap(), before);
        // Changes that the user didn't make don't need one.
        store.set_status("/a", Status::Enabled, None).unwrap();
    }

    #[test]
    fn chunks_are_read_without_sorting_them_first() {
        let mut store = SqliteStore::in_memory();
        let plan = query_as(AssertSqlSafe(format!("EXPLAIN QUERY PLAN {CHUNKS_QUERY}")))
            .bind("x")
            .fetch_all(&mut store.connection);
        let plan: Vec<(i64, i64, i64, String)> = block_on(plan).unwrap();
        assert!(!plan.is_empty());
        for (.., step) in plan {
            assert!(!step.contains("TEMP B-TREE"), "{step}");
        }
    }

    #[test]
    fn chunks_can_be_read_while_documents_are_saved() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = SqliteStore::open_at(directory.path());
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        let chunk = Chunk {
            range: 0..1,
            embedding: vec![0.5, -2.0],
        };
        let with_chunks = |name: &str| Document {
            chunks: vec![chunk.clone(); 2],
            ..document(name)
        };
        for name in ["1.md", "2.md"] {
            store.add_document("/a", &with_chunks(name), "x").unwrap();
        }
        let read = store.chunks_job("x");
        let mut count = 0;
        read(&mut |chunk| {
            assert_eq!((chunk.path, chunk.embedding), ("/a", &[0.5, -2.0][..]));
            count += 1;
            let new = with_chunks(&format!("new {count}.md"));
            store.add_document("/a", &new, "x").unwrap();
        })
        .unwrap();
        // Those added since aren't included.
        assert_eq!(count, 4);
    }

    #[test]
    fn removed_api_keys_are_erased() {
        const KEY: &str = "a-key-that-is-not-anywhere-else";
        let removals: [fn(&mut SqliteStore); 2] = [
            |store| store.set_api_key(None).unwrap(),
            // As when undoing the migration.
            |store| execute(&mut store.connection, "DROP TABLE settings").unwrap(),
        ];
        for remove in removals {
            let directory = tempfile::tempdir().unwrap();
            let has_key = || {
                fs::read_dir(directory.path()).unwrap().any(|file| {
                    let contents = fs::read(file.unwrap().path()).unwrap();
                    contents
                        .windows(KEY.len())
                        .any(|part| part == KEY.as_bytes())
                })
            };
            // Closing moves the latest changes to the database itself.
            let close = |store: SqliteStore| block_on(store.connection.close()).unwrap();

            let mut store = SqliteStore::open_at(directory.path());
            store.set_api_key(Some(KEY)).unwrap();
            close(store);
            assert!(has_key());

            let mut store = SqliteStore::open_at(directory.path());
            remove(&mut store);
            close(store);
            assert!(!has_key());
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_databases_with_a_key() {
        use std::os::unix::fs::PermissionsExt;

        const FOR_OTHERS: u32 = 0o077;
        let directory = tempfile::tempdir().unwrap();
        let assert_private = || {
            let files: Vec<_> = fs::read_dir(directory.path()).unwrap().collect();
            // The database and the files with its latest changes.
            assert_eq!(files.len(), 3);
            for file in files {
                let file = file.unwrap();
                let mode = file.metadata().unwrap().permissions().mode();
                assert_eq!(mode & FOR_OTHERS, 0, "{:?}", file.path());
            }
        };
        let mut store = SqliteStore::open_at(directory.path());
        let database = directory.path().join("test.sqlite3");
        fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).unwrap();
        store.set_api_key(Some("key")).unwrap();
        assert_private();
        drop(store);

        let mut store = SqliteStore::open_at(directory.path());
        store
            .add_tag(&tag("a", 0x010203), &Action::example())
            .unwrap();
        assert_private();
    }

    #[test]
    fn duplicates_are_rejected() {
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        assert!(
            store
                .add_item(&item("/a", &[], Status::Idle), &Action::example())
                .is_err()
        );
        store.add_tag(&tag("Rust", 0), &Action::example()).unwrap();
        assert!(store.add_tag(&tag("rust", 0), &Action::example()).is_err());

        let (items, tags) = store.load().unwrap();
        assert_eq!((items.len(), tags.len()), (1, 1));
    }

    #[test]
    fn only_the_status_of_the_given_item_changes() {
        let mut store = SqliteStore::in_memory();
        store.add_tag(&tag("a", 0), &Action::example()).unwrap();
        store
            .add_item(&item("/a", &["a"], Status::Idle), &Action::example())
            .unwrap();
        store
            .add_item(&item("/b", &["a"], Status::Idle), &Action::example())
            .unwrap();
        store.set_status("/a", Status::Disabled, None).unwrap();
        assert!(store.set_status("/c", Status::Disabled, None).is_err());

        let expected = [
            item("/b", &["a"], Status::Idle),
            item("/a", &["a"], Status::Disabled),
        ];
        assert_eq!(store.load().unwrap().0, expected);
    }

    #[test]
    fn edits_replace_the_title_and_tags_of_one_item() {
        let mut store = SqliteStore::in_memory();
        for name in ["a", "b", "c"] {
            store.add_tag(&tag(name, 0), &Action::example()).unwrap();
        }
        let other = item("/b", &["a", "b"], Status::Idle);
        store
            .add_item(
                &item("/a", &["a", "b"], Status::Disabled),
                &Action::example(),
            )
            .unwrap();
        store.add_item(&other, &Action::example()).unwrap();
        store
            .edit_item("/a", "New", &["c".into(), "a".into()], &Action::example())
            .unwrap();

        let edited = ItemRecord {
            title: "New".into(),
            ..item("/a", &["c", "a"], Status::Disabled)
        };
        let expected = [other, edited];
        assert_eq!(store.load().unwrap().0, expected);

        // Failed edits leave the item as it was.
        assert!(
            store
                .edit_item("/a", "X", &["unknown".into()], &Action::example())
                .is_err()
        );
        assert!(
            store
                .edit_item("/unknown", "X", &[], &Action::example())
                .is_err()
        );
        assert_eq!(store.load().unwrap().0, expected);
    }

    #[test]
    fn changes_to_an_item_update_its_time() {
        let created = item("/a", &[], Status::Idle).created_at;
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        store
            .add_item(&item("/b", &[], Status::Idle), &Action::example())
            .unwrap();
        let mut updated_at = |change: fn(&mut SqliteStore) -> io::Result<()>| -> [i64; 2] {
            change(&mut store).unwrap();
            let sql = "SELECT updated_at FROM directories ORDER BY path";
            let times = query_scalar(sql).fetch_all(&mut store.connection);
            block_on(times).unwrap().try_into().unwrap()
        };

        let created = nanoseconds(created).unwrap();
        assert_eq!(updated_at(|_| Ok(())), [created; 2]);
        let [edited, other] = updated_at(|store| {
            store
                .edit_item("/a", "New", &[], &Action::example())
                .map(drop)
        });
        assert!(edited > created && other == created);
        let [disabled, other] =
            updated_at(|store| store.set_status("/a", Status::Disabled, None).map(drop));
        assert!(disabled > edited && other == created);
    }

    #[test]
    fn updated_at_starts_as_created_at_in_older_databases() {
        const VERSION_BEFORE: i64 = 2;
        let mut connection = empty_database();
        block_on(MIGRATOR.run_to(VERSION_BEFORE, &mut connection)).unwrap();
        execute(
            &mut connection,
            "INSERT INTO directories VALUES (4, 'A', '/a', 'idle', 10), (9, 'B', '/b', 'disabled', 20);
             INSERT INTO tags VALUES (3, 'c', '', 0);
             INSERT INTO directory_tags VALUES (9, 3, 0);",
        )
        .unwrap();
        block_on(prepare(&mut connection)).unwrap();

        let sql = "SELECT id, created_at, updated_at FROM directories ORDER BY id";
        let times: Vec<(i64, i64, i64)> =
            block_on(query_as(sql).fetch_all(&mut connection)).unwrap();
        assert_eq!(times, [(4, 10, 10), (9, 20, 20)]);
        let items = block_on(load_items(&mut connection)).unwrap();
        assert_eq!(items[0].tags, ["c"]);
        assert!(items[1].tags.is_empty());
    }

    #[test]
    fn documents_belong_to_one_item() {
        let names = |names: &[&'static str]| -> Vec<String> {
            names.iter().map(|name| (*name).into()).collect()
        };
        let documents = |store: &mut SqliteStore, path| {
            let names = store.documents(path).unwrap().into_keys();
            let mut names: Vec<_> = names.collect();
            names.sort_unstable();
            names
        };
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        store
            .add_item(&item("/b", &[], Status::Idle), &Action::example())
            .unwrap();
        for name in ["1.md", "2.md", "2.md"] {
            store.add_document("/a", &document(name), "").unwrap();
        }
        store.add_document("/b", &document("1.md"), "").unwrap();
        store.remove_document("/b", "2.md").unwrap();
        assert!(
            store
                .add_document("/unknown", &document("1.md"), "")
                .is_err()
        );
        assert_eq!(documents(&mut store, "/a"), names(&["1.md", "2.md"]));
        assert_eq!(documents(&mut store, "/b"), names(&["1.md"]));
        let counts = store.load().unwrap().0.into_iter();
        let counts: Vec<_> = counts.map(|item| item.document_count).collect();
        assert_eq!(counts, [1, 2]);

        store.remove_document("/a", "1.md").unwrap();
        assert_eq!(documents(&mut store, "/a"), names(&["2.md"]));
        assert_eq!(documents(&mut store, "/b"), names(&["1.md"]));
    }

    #[test]
    fn documents_are_not_saved_without_all_their_chunks() {
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        execute(
            &mut store.connection,
            "CREATE TRIGGER fail BEFORE INSERT ON chunks WHEN NEW.position = 1
             BEGIN SELECT RAISE(ABORT, 'full'); END",
        )
        .unwrap();
        let chunk = Chunk {
            range: 0..1,
            embedding: vec![1.0],
        };
        let document = Document {
            chunks: vec![chunk; 2],
            ..document("1.md")
        };
        let error = store.add_document("/a", &document, "test").unwrap_err();
        assert!(error.to_string().contains("full"), "{error}");
        assert!(store.documents("/a").unwrap().is_empty());
    }

    #[test]
    fn chunks_are_deleted_with_their_document() {
        let chunk = |range, embedding: &[f32]| Chunk {
            range,
            embedding: embedding.to_vec(),
        };
        let chunks = vec![
            chunk(5..9, &[0.1, -2.5, f32::MIN_POSITIVE]),
            chunk(0..7, &[1.0]),
        ];
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        for name in ["1.md", "2.md", "3.md"] {
            let document = Document {
                name: name.into(),
                hash: vec![0, 1, 255],
                file: Some(FileState {
                    stamp: FileStamp {
                        size: u64::MAX >> 1,
                        // Before 1970, as files can be.
                        modified: "1960-01-01T00:00:00.5Z".parse().unwrap(),
                    },
                    hash: vec![2],
                    seen_at: "2200-01-01T00:00:00Z".parse().unwrap(),
                }),
                chunks: chunks.clone(),
            };
            store.add_document("/a", &document, "test").unwrap();
            let expected = (document, vec!["test".to_owned(); 2]);
            assert_eq!(store.document("/a", name), Some(expected));
        }

        let mut count_after = |change: fn(&mut SqliteStore) -> io::Result<()>| -> i64 {
            change(&mut store).unwrap();
            let count = query_scalar("SELECT count(*) FROM chunks");
            block_on(count.fetch_one(&mut store.connection)).unwrap()
        };
        assert_eq!(count_after(|_| Ok(())), 6);
        assert_eq!(count_after(|store| store.remove_document("/a", "1.md")), 4);
        assert_eq!(
            count_after(|store| store.set_status("/a", Status::Disabled, None).map(drop)),
            0
        );
    }

    #[test]
    fn documents_from_before_chunks_had_a_location_are_registered_again() {
        const WITHOUT_CHUNKS: i64 = 4;
        const WITH_TEXT: i64 = 5;
        for version in [WITHOUT_CHUNKS, WITH_TEXT] {
            let mut connection = empty_database();
            block_on(MIGRATOR.run_to(version, &mut connection)).unwrap();
            execute(
                &mut connection,
                "INSERT INTO directories VALUES (1, 'A', '/a', 'enabled', 10, 20, '/mnt');
                 INSERT INTO documents VALUES (1, 1, '1.md');",
            )
            .unwrap();
            if version == WITH_TEXT {
                let chunk = "INSERT INTO chunks VALUES (1, 1, 'test', 0, 'Text', x'00000000')";
                execute(&mut connection, chunk).unwrap();
            }
            block_on(prepare(&mut connection)).unwrap();
            let items = block_on(load_items(&mut connection)).unwrap();
            assert_eq!(items[0].document_count, 0);
            assert_eq!(items[0].mount_point.as_deref(), Some("/mnt"));
            let chunks = query_scalar("SELECT count(*) FROM chunks").fetch_one(&mut connection);
            let chunks: i64 = block_on(chunks).unwrap();
            assert_eq!(chunks, 0);
        }
    }

    #[test]
    fn only_disabling_removes_documents_and_the_mount_point() {
        let mut store = SqliteStore::in_memory();
        for path in ["/a", "/b"] {
            store
                .add_item(&item(path, &[], Status::Idle), &Action::example())
                .unwrap();
            store.add_document(path, &document("1.md"), "").unwrap();
            store.set_mount_point(path, Some("/mnt")).unwrap();
        }
        assert!(store.set_mount_point("/unknown", None).is_err());
        let mut kept = |status| {
            store.set_status("/a", status, None).unwrap();
            let items = store.load().unwrap().0.into_iter();
            items
                .map(|item| (item.document_count, item.mount_point.is_some()))
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(Status::Enabled), [(1, true), (1, true)]);
        assert_eq!(kept(Status::Idle), [(1, true), (1, true)]);
        assert_eq!(kept(Status::Disabled), [(1, true), (0, false)]);
    }

    #[test]
    fn items_with_an_unknown_tag_leave_nothing_behind() {
        let mut store = SqliteStore::in_memory();
        store.add_tag(&tag("known", 0), &Action::example()).unwrap();
        let item = item("/a", &["known", "unknown"], Status::Idle);
        assert!(store.add_item(&item, &Action::example()).is_err());

        assert!(store.load().unwrap().0.is_empty());
        let links = query_scalar("SELECT count(*) FROM directory_tags");
        let links: i64 = block_on(links.fetch_one(&mut store.connection)).unwrap();
        assert_eq!(links, 0);
    }

    #[test]
    fn databases_from_a_newer_version_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        let mut store = SqliteStore::open(&path).unwrap();
        let migration = "INSERT INTO _sqlx_migrations VALUES (9999, '', 0, TRUE, x'', 0)";
        execute(&mut store.connection, migration).unwrap();
        drop(store);

        let errors = [
            SqliteStore::open(&path).err().unwrap(),
            migrate_file(&path, Direction::Down).err().unwrap(),
        ];
        for error in errors.map(|error| error.to_string()) {
            assert!(error.contains(path.to_str().unwrap()), "{error}");
            assert!(error.contains("newer version"), "{error}");
        }
    }

    #[test]
    fn databases_from_before_sqlx_are_adopted() {
        // The migrations there were at the time.
        const VERSIONS: [i64; 2] = [1, 2];
        for version in VERSIONS {
            let mut connection = empty_database();
            let migrations = MIGRATOR.iter().filter(|migration| {
                migration.migration_type.is_up_migration() && migration.version <= version
            });
            for migration in migrations {
                execute(&mut connection, migration.sql.as_str()).unwrap();
            }
            execute(&mut connection, format!("PRAGMA user_version = {version}")).unwrap();
            // Only the first version allows colors out of range.
            let color = if version == 1 { -1 } else { 0xFFFFFFFF_i64 };
            execute(
                &mut connection,
                format!(
                    "INSERT INTO directories VALUES (1, 'Title', '/a', 'idle', 0);
                     INSERT INTO tags VALUES (3, 'c', '', 0x010203FF), (7, 'a', '', {color});
                     INSERT INTO directory_tags VALUES (1, 7, 0), (1, 3, 1);"
                ),
            )
            .unwrap();

            block_on(prepare(&mut connection)).unwrap();
            let (items, tags) = block_on(async {
                let items = load_items(&mut connection).await.unwrap();
                (items, load_tags(&mut connection).await.unwrap())
            });
            assert_eq!(items[0].tags, ["a", "c"]);
            let tags: Vec<_> = tags.iter().map(|tag| (&*tag.name, tag.color)).collect();
            assert_eq!(tags, [("c", Color(0x010203ff)), ("a", Color(0xffffffff))]);

            let mut expected = SqliteStore::in_memory().connection;
            assert_eq!(schema(&mut connection), schema(&mut expected));
            assert_eq!(
                block_on(applied_versions(&mut connection)).unwrap(),
                block_on(applied_versions(&mut expected)).unwrap()
            );
        }
    }

    #[test]
    fn each_migration_can_be_undone() {
        let mut undone = empty_database();
        let latest = block_on(migrate(&mut undone, Direction::Up)).unwrap();
        assert_eq!(latest, latest_version());

        let mut version = latest;
        while version > 0 {
            let previous = block_on(migrate(&mut undone, Direction::Down)).unwrap();
            assert_eq!(previous, version - 1);
            version = previous;

            let mut expected = empty_database();
            block_on(MIGRATOR.run_to(version, &mut expected)).unwrap();
            assert_eq!(
                schema(&mut undone),
                schema(&mut expected),
                "version {version}"
            );
        }
        assert!(block_on(migrate(&mut undone, Direction::Down)).is_err());
        assert_eq!(
            block_on(migrate(&mut undone, Direction::Up)).unwrap(),
            latest
        );
    }

    #[test]
    fn only_failed_steps_have_a_reason_and_only_known_names_are_kept() {
        let mut connection = empty_database();
        block_on(migrate(&mut connection, Direction::Up)).unwrap();
        let action = "INSERT INTO actions (kind, name, path, created_at) \
                      VALUES ('ask', 'cat', NULL, 0)";
        execute(&mut connection, action).unwrap();
        let step = |kind: &str, reason: &str| {
            format!(
                "INSERT INTO trace_events (action_id, kind, reason, message, created_at) \
                 VALUES (1, {kind}, {reason}, 'Message', 0)"
            )
        };
        for (kind, reason) in [("'failed'", "'store'"), ("'started'", "NULL")] {
            execute(&mut connection, step(kind, reason)).unwrap();
        }
        for (kind, reason) in [
            ("'failed'", "NULL"),
            ("'started'", "'store'"),
            ("'failed'", "'nonsense'"),
            ("'nonsense'", "NULL"),
        ] {
            let result = execute(&mut connection, step(kind, reason));
            assert!(result.is_err(), "{kind} with {reason} was kept");
        }
        // The same is checked when reading, in case the table was changed.
        assert!(trace_kind(TraceName::Failed, None).is_err());
        assert!(trace_kind(TraceName::Started, Some(ReasonName::Store)).is_err());
        assert_eq!(
            trace_kind(TraceName::Failed, Some(ReasonName::Embedder)).unwrap(),
            TraceKind::Failed(FailureReason::Embedder)
        );
    }

    #[test]
    fn undoing_the_color_check_keeps_data() {
        const VERSION_BEFORE: i64 = 1;
        let mut store = SqliteStore::in_memory();
        store
            .add_tag(&tag("c", 0x010203), &Action::example())
            .unwrap();
        store
            .add_tag(&tag("a", 0xfefdfc), &Action::example())
            .unwrap();
        store
            .add_item(&item("/a", &["a", "c"], Status::Idle), &Action::example())
            .unwrap();
        let before = store.load().unwrap();

        while block_on(migrate(&mut store.connection, Direction::Down)).unwrap() > VERSION_BEFORE {}
        block_on(migrate(&mut store.connection, Direction::Up)).unwrap();
        assert_eq!(store.load().unwrap(), before);
    }

    #[test]
    fn undoing_file_states_and_new_kinds_keeps_the_rest() {
        const BEFORE_FILE_STATES: i64 = 11;
        let mut store = SqliteStore::in_memory();
        store
            .add_item(&item("/a", &[], Status::Idle), &Action::example())
            .unwrap();
        let file = FileState {
            stamp: FileStamp {
                size: 1,
                modified: Timestamp::UNIX_EPOCH,
            },
            hash: vec![1],
            seen_at: Timestamp::UNIX_EPOCH,
        };
        let document = Document {
            file: Some(file),
            ..document("a.md")
        };
        store.add_document("/a", &document, "x").unwrap();
        let action = store.add_action(&Action::example()).unwrap();
        let step = |step| TraceEvent::from_step(step, action, Timestamp::UNIX_EPOCH, None);
        let sent = step(TraceStep::QuerySent { text: "cat" });
        let renamed = step(TraceStep::Renamed { from: "a", to: "b" });
        store.add_trace_events(&[sent.clone(), renamed]).unwrap();
        let kept = Action {
            kind: ActionKind::KeepDocuments,
            ..Action::example()
        };
        store.keep_documents("/a", &[], &kept).unwrap();
        let actions = store.actions(None, 10).unwrap();

        while block_on(migrate(&mut store.connection, Direction::Down)).unwrap()
            > BEFORE_FILE_STATES
        {}
        block_on(migrate(&mut store.connection, Direction::Up)).unwrap();
        // Steps and actions of kinds that weren't known are gone, and files are
        // unknown.
        assert_eq!(store.trace_events(action).unwrap(), [sent]);
        assert_eq!(store.actions(None, 10).unwrap(), actions[1..]);
        let expected = Document {
            file: None,
            ..document
        };
        assert_eq!(store.document("/a", "a.md"), Some((expected, Vec::new())));
    }

    #[test]
    fn migrations_that_leave_broken_links_change_nothing() {
        let mut connection = empty_database();
        execute(
            &mut connection,
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE a (id INTEGER PRIMARY KEY);
             CREATE TABLE b (a_id INTEGER REFERENCES a (id));
             INSERT INTO b VALUES (1);",
        )
        .unwrap();
        let before = schema(&mut connection);
        assert!(block_on(migrate(&mut connection, Direction::Up)).is_err());
        assert_eq!(schema(&mut connection), before);
    }

    #[test]
    fn missing_databases_are_not_created_to_undo_migrations() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        assert!(migrate_file(&path, Direction::Down).is_err());
        assert!(!path.exists());
        let version = migrate_file(&path, Direction::Up).unwrap();
        assert_eq!(version, latest_version());
    }

    #[test]
    fn foreign_keys_and_color_checks_are_enforced() {
        let mut connection = SqliteStore::in_memory().connection;
        let mut insert = |color: i64| {
            let tag = format!("INSERT INTO tags VALUES (NULL, 'a', '', {color})");
            execute(&mut connection, tag)
        };
        assert!(insert(-1).is_err());
        assert!(insert(i64::from(u32::MAX) + 1).is_err());
        assert!(insert(u32::MAX.into()).is_ok());
        let link = "INSERT INTO directory_tags VALUES (1, 1, 0)";
        assert!(execute(&mut connection, link).is_err());
    }

    #[test]
    fn instances_can_create_the_database_together() {
        const ROUNDS: usize = 20;
        let directory = tempfile::tempdir().unwrap();
        for round in 0..ROUNDS {
            let path = directory.path().join(format!("{round}.sqlite3"));
            let start = Barrier::new(2);
            let open = || {
                start.wait();
                SqliteStore::open(&path).map(drop)
            };
            thread::scope(|scope| {
                let other = scope.spawn(open);
                open().unwrap();
                other.join().unwrap().unwrap();
            });
        }
    }

    #[test]
    fn documents_are_saved_without_waiting_for_the_disk() {
        const NORMAL: i64 = 1;
        let directory = tempfile::tempdir().unwrap();
        let mut connection = SqliteStore::open_at(directory.path()).connection;
        let mode = query_scalar("PRAGMA journal_mode").fetch_one(&mut connection);
        let mode: String = block_on(mode).unwrap();
        let synchronous = query_scalar("PRAGMA synchronous").fetch_one(&mut connection);
        let synchronous: i64 = block_on(synchronous).unwrap();
        assert_eq!((mode.as_str(), synchronous), ("wal", NORMAL));
    }

    #[test]
    fn unreadable_databases_are_named_in_the_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        fs::write(&path, "This is text rather than a database. ".repeat(100)).unwrap();
        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
    }
}
