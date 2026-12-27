use std::{
    fmt::Display,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{Rgba, rgba};
use jiff::Timestamp;
use rusqlite::{
    Connection, Row, ToSql, params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};
use rusqlite_migration::{
    Error as MigrationError, M, MigrationDefinitionError, Migrations, SchemaVersion,
};

use super::{ItemRecord, Status, Store, Tag};

/// Within the user's data folder.
const DATABASE_PATH: &str = "indexer/indexer.sqlite3";

/// Applied in order. Databases remember how many they have had, so only ever
/// append to this list, and never change a migration that has been released.
///
/// Foreign keys aren't enforced meanwhile, so that tables can be replaced. Such
/// migrations need `foreign_key_check`.
const MIGRATIONS: &[M] = &[
    M::up(include_str!(
        "../../migrations/0001_create_directories_and_tags.up.sql"
    ))
    .down(include_str!(
        "../../migrations/0001_create_directories_and_tags.down.sql"
    )),
    M::up(include_str!(
        "../../migrations/0002_check_tag_colors.up.sql"
    ))
    .down(include_str!(
        "../../migrations/0002_check_tag_colors.down.sql"
    ))
    .foreign_key_check(),
];

/// How long to wait while another program is writing to the database. Saving
/// blocks the window, so this is much shorter than the default of 5 seconds.
const LOCK_TIMEOUT: Duration = Duration::from_millis(500);

/// Keeps items, as directories, and tags in an SQLite database.
pub struct SqliteStore {
    connection: Connection,
}

/// Which migrations to run.
#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    /// All that the database hasn't had yet.
    Up,
    /// Undoes the last one.
    Down,
}

impl SqliteStore {
    /// Opens the user's own database.
    pub fn open_default() -> io::Result<Self> {
        Self::open(&default_path()?)
    }

    /// Opens the database at `path`, which is created if it doesn't exist.
    fn open(path: &Path) -> io::Result<Self> {
        connect(path)
            .and_then(Self::new)
            .map_err(|error| describe("open", path.display(), error))
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::new(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn new(mut connection: Connection) -> io::Result<Self> {
        migrate(&mut connection, Direction::Up)?;
        connection
            .busy_timeout(LOCK_TIMEOUT)
            .map_err(io::Error::other)?;
        Ok(Self { connection })
    }

    fn read_error(&self, error: rusqlite::Error) -> io::Error {
        let path = self.connection.path().unwrap_or_default();
        describe("read", path, io::Error::other(error))
    }

    fn load_items(&self) -> rusqlite::Result<Vec<ItemRecord>> {
        let mut tags = self.connection.prepare(
            "SELECT tags.name FROM directory_tags
             JOIN tags ON tags.id = directory_tags.tag_id
             WHERE directory_tags.directory_id = ?1
             ORDER BY directory_tags.position",
        )?;
        self.connection
            .prepare(
                "SELECT id, title, path, status, created_at FROM directories
                 ORDER BY id DESC",
            )?
            .query_map([], |row| {
                let id: i64 = row.get("id")?;
                Ok(ItemRecord {
                    title: row.get::<_, String>("title")?.into(),
                    path: row.get::<_, String>("path")?.into(),
                    tags: tags
                        .query_map([id], |row| Ok(row.get::<_, String>("name")?.into()))?
                        .collect::<rusqlite::Result<_>>()?,
                    created_at: row.get::<_, Nanoseconds>("created_at")?.0,
                    status: row.get("status")?,
                })
            })?
            .collect()
    }

    fn load_tags(&self) -> rusqlite::Result<Vec<Tag>> {
        let tag = |row: &Row| {
            Ok(Tag {
                name: row.get::<_, String>("name")?.into(),
                description: row.get::<_, String>("description")?.into(),
                color: rgba(row.get("color")?),
            })
        };
        self.connection
            .prepare("SELECT name, description, color FROM tags ORDER BY id")?
            .query_map([], tag)?
            .collect()
    }

    fn insert_item(&mut self, item: &ItemRecord) -> rusqlite::Result<()> {
        // Rolled back when dropped without a commit.
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO directories (title, path, status, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                item.title.as_str(),
                item.path.as_str(),
                item.status,
                Nanoseconds(item.created_at)
            ],
        )?;
        let id = transaction.last_insert_rowid();
        for (position, tag) in item.tags.iter().enumerate() {
            // Without such a tag, its id is null and the insertion fails.
            transaction.execute(
                "INSERT INTO directory_tags (directory_id, tag_id, position)
                 VALUES (?1, (SELECT id FROM tags WHERE name = ?2), ?3)",
                params![id, tag.as_str(), position as i64],
            )?;
        }
        transaction.commit()
    }

    fn insert_tag(&self, tag: &Tag) -> rusqlite::Result<()> {
        self.connection.execute(
            "INSERT INTO tags (name, description, color) VALUES (?1, ?2, ?3)",
            params![
                tag.name.as_str(),
                tag.description.as_str(),
                color_code(tag.color)
            ],
        )?;
        Ok(())
    }
}

impl Store for SqliteStore {
    fn load(&self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
        let items = self.load_items().map_err(|error| self.read_error(error))?;
        let tags = self.load_tags().map_err(|error| self.read_error(error))?;
        Ok((items, tags))
    }

    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()> {
        self.insert_item(item).map_err(io::Error::other)
    }

    fn add_tag(&mut self, tag: &Tag) -> io::Result<()> {
        self.insert_tag(tag).map_err(io::Error::other)
    }
}

fn default_path() -> io::Result<PathBuf> {
    dirs::data_dir()
        .map(|directory| directory.join(DATABASE_PATH))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no user data folder"))
}

fn connect(path: &Path) -> io::Result<Connection> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    Connection::open(path).map_err(io::Error::other)
}

/// Migrates the user's own database without opening the app, and returns its
/// new version.
pub fn migrate_default(direction: Direction) -> io::Result<usize> {
    migrate_file(&default_path()?, direction)
}

fn migrate_file(path: &Path, direction: Direction) -> io::Result<usize> {
    let migrate = || {
        // Don't create a database only to find nothing to undo.
        if direction == Direction::Down {
            fs::metadata(path)?;
        }
        migrate(&mut connect(path)?, direction)
    };
    migrate().map_err(|error| describe("migrate", path.display(), error))
}

/// Returns the new version, which is the number of migrations applied.
fn migrate(connection: &mut Connection, direction: Direction) -> io::Result<usize> {
    // The bundled SQLite enforces foreign keys by default. Migrations can't
    // change that themselves, as they run in a transaction.
    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(io::Error::other)?;
    let migrations = Migrations::from_slice(MIGRATIONS);
    match direction {
        Direction::Up => migrations
            .to_latest(connection)
            // Another instance may have just applied the same migrations, in
            // which case there is nothing left to do the second time.
            .or_else(|_| migrations.to_latest(connection)),
        Direction::Down => match migrations
            .current_version(connection)
            .map_err(migration_error)?
        {
            SchemaVersion::NoneSet => {
                return Err(io::Error::other("there are no migrations to undo"));
            }
            SchemaVersion::Inside(version) => migrations.to_version(connection, version.get() - 1),
            // Only the newer version of the app knows how to undo these.
            SchemaVersion::Outside(_) => Err(MigrationError::MigrationDefinition(
                MigrationDefinitionError::DatabaseTooFarAhead,
            )),
        },
    }
    .map_err(migration_error)?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(io::Error::other)?;
    let version = migrations
        .current_version(connection)
        .map_err(migration_error)?;
    Ok(usize::from(&version))
}

/// Adds what was being done, and to which database.
fn describe(action: &str, path: impl Display, error: io::Error) -> io::Error {
    let message = format!("Couldn't {action} the database at {path}: {error}");
    io::Error::new(error.kind(), message)
}

/// Shortens the errors that are most likely to be shown to the user.
fn migration_error(error: MigrationError) -> io::Error {
    match error {
        // Leaves out the query, which is the whole migration.
        MigrationError::RusqliteError { err, .. } => io::Error::other(err),
        MigrationError::MigrationDefinition(MigrationDefinitionError::DatabaseTooFarAhead) => {
            io::Error::other("it was last used by a newer version of the app")
        }
        error => io::Error::other(error),
    }
}

/// The inverse of [`rgba`]. GPUI's own conversion rounds down, which can change
/// the color.
fn color_code(color: Rgba) -> u32 {
    let channels = [color.r, color.g, color.b, color.a];
    u32::from_be_bytes(channels.map(|channel| (channel * f32::from(u8::MAX)).round() as u8))
}

impl ToSql for Status {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        let name = match self {
            Status::Enabled => "enabled",
            Status::Idle => "idle",
            Status::Disabled => "disabled",
        };
        Ok(name.into())
    }
}

impl FromSql for Status {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "enabled" => Ok(Status::Enabled),
            "idle" => Ok(Status::Idle),
            "disabled" => Ok(Status::Disabled),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

/// A timestamp stored as nanoseconds since the Unix epoch.
struct Nanoseconds(Timestamp);

impl ToSql for Nanoseconds {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        i64::try_from(self.0.as_nanosecond())
            .map(Into::into)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
    }
}

impl FromSql for Nanoseconds {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Timestamp::from_nanosecond(value.as_i64()?.into())
            .map(Self)
            .map_err(FromSqlError::other)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread};

    use gpui::rgb;

    use super::*;
    use crate::theme;

    fn item(path: &'static str, tags: &[&'static str], status: Status) -> ItemRecord {
        ItemRecord {
            title: "Title".into(),
            path: path.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            created_at: "2026-12-27T07:21:20.043971094Z".parse().unwrap(),
            status,
        }
    }

    fn tag(name: &'static str, color: u32) -> Tag {
        Tag {
            name: name.into(),
            description: "Description".into(),
            color: rgb(color),
        }
    }

    #[test]
    fn migrations_are_valid() {
        Migrations::from_slice(MIGRATIONS).validate().unwrap();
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
            store.add_tag(tag).unwrap();
        }
        for item in items.iter().rev() {
            store.add_item(item).unwrap();
        }
        drop(store);

        let (loaded_items, loaded_tags) = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(loaded_items, items);
        assert_eq!(loaded_tags, tags);
    }

    #[test]
    fn duplicates_are_rejected() {
        let mut store = SqliteStore::in_memory();
        store.add_item(&item("/a", &[], Status::Idle)).unwrap();
        assert!(store.add_item(&item("/a", &[], Status::Idle)).is_err());
        store.add_tag(&tag("Rust", 0)).unwrap();
        assert!(store.add_tag(&tag("rust", 0)).is_err());

        let (items, tags) = store.load().unwrap();
        assert_eq!((items.len(), tags.len()), (1, 1));
    }

    #[test]
    fn items_with_an_unknown_tag_leave_nothing_behind() {
        let mut store = SqliteStore::in_memory();
        store.add_tag(&tag("known", 0)).unwrap();
        let item = item("/a", &["known", "unknown"], Status::Idle);
        assert!(store.add_item(&item).is_err());

        assert!(store.load().unwrap().0.is_empty());
        let links = "SELECT count(*) FROM directory_tags";
        let links: i64 = store
            .connection
            .query_row(links, [], |row| row.get(0))
            .unwrap();
        assert_eq!(links, 0);
    }

    #[test]
    fn databases_from_a_newer_version_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        let store = SqliteStore::open(&path).unwrap();
        store
            .connection
            .pragma_update(None, "user_version", i32::MAX)
            .unwrap();
        drop(store);
        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
        assert!(error.contains("newer version"), "{error}");
        let error = migrate_file(&path, Direction::Down).err().unwrap();
        assert!(error.to_string().contains("newer version"), "{error}");
    }

    #[test]
    fn migrations_keep_existing_data() {
        let mut connection = Connection::open_in_memory().unwrap();
        Migrations::from_slice(&MIGRATIONS[..1])
            .to_latest(&mut connection)
            .unwrap();
        connection
            .execute_batch(
                "INSERT INTO directories VALUES (1, 'Title', '/a', 'idle', 0);
                 INSERT INTO tags VALUES (3, 'c', '', 0x010203FF), (7, 'a', '', -1);
                 INSERT INTO directory_tags VALUES (1, 7, 0), (1, 3, 1);",
            )
            .unwrap();

        let (items, tags) = SqliteStore::new(connection).unwrap().load().unwrap();
        assert_eq!(items[0].tags, ["a", "c"]);
        let tags: Vec<_> = tags.iter().map(|tag| (&*tag.name, tag.color)).collect();
        assert_eq!(tags, [("c", rgb(0x010203)), ("a", rgb(0xffffff))]);
    }

    /// The definitions of all tables, apart from the quotes added by renaming.
    fn schema(connection: &Connection) -> Vec<String> {
        connection
            .prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|sql: rusqlite::Result<String>| sql.unwrap().replace('"', ""))
            .collect()
    }

    #[test]
    fn each_migration_can_be_undone() {
        let mut undone = Connection::open_in_memory().unwrap();
        migrate(&mut undone, Direction::Up).unwrap();
        for version in (0..MIGRATIONS.len()).rev() {
            assert_eq!(migrate(&mut undone, Direction::Down).unwrap(), version);

            let mut expected = Connection::open_in_memory().unwrap();
            Migrations::from_slice(MIGRATIONS)
                .to_version(&mut expected, version)
                .unwrap();
            assert_eq!(schema(&undone), schema(&expected), "version {version}");
        }
        assert!(migrate(&mut undone, Direction::Down).is_err());
        let latest = migrate(&mut undone, Direction::Up).unwrap();
        assert_eq!(latest, MIGRATIONS.len());
    }

    #[test]
    fn undoing_the_color_check_keeps_data() {
        const VERSION_BEFORE: usize = 1;
        let mut store = SqliteStore::in_memory();
        store.add_tag(&tag("c", 0x010203)).unwrap();
        store.add_tag(&tag("a", 0xfefdfc)).unwrap();
        store
            .add_item(&item("/a", &["a", "c"], Status::Idle))
            .unwrap();
        let before = store.load().unwrap();

        while migrate(&mut store.connection, Direction::Down).unwrap() > VERSION_BEFORE {}
        assert_eq!(store.load().unwrap(), before);
        migrate(&mut store.connection, Direction::Up).unwrap();
        assert_eq!(store.load().unwrap(), before);
    }

    #[test]
    fn missing_databases_are_not_created_to_undo_migrations() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        assert!(migrate_file(&path, Direction::Down).is_err());
        assert!(!path.exists());
        assert_eq!(
            migrate_file(&path, Direction::Up).unwrap(),
            MIGRATIONS.len()
        );
    }

    #[test]
    fn foreign_keys_and_color_checks_are_enforced() {
        let connection = SqliteStore::in_memory().connection;
        let color = "INSERT INTO tags (name, description, color) VALUES ('a', '', ?1)";
        assert!(connection.execute(color, [-1]).is_err());
        assert!(connection.execute(color, [1_i64 << 32]).is_err());
        assert!(connection.execute(color, [u32::MAX]).is_ok());
        let link = "INSERT INTO directory_tags VALUES (1, 1, 0)";
        assert!(connection.execute(link, []).is_err());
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
    fn unreadable_databases_are_named_in_the_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.sqlite3");
        fs::write(&path, "This is text rather than a database. ".repeat(100)).unwrap();
        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
    }

    #[test]
    fn color_codes_are_exact() {
        for color in theme::TAG_COLORS {
            assert_eq!(rgba(color_code(rgb(color))), rgb(color));
        }
        for channel in 0..=u8::MAX {
            let code = u32::from_be_bytes([channel; 4]);
            assert_eq!(color_code(rgba(code)), code);
        }
    }
}
