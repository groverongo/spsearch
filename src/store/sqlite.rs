use std::{fs, io, path::Path};

use gpui::{Rgba, rgba};
use jiff::Timestamp;
use rusqlite::{
    Connection, Row, ToSql, params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};
use rusqlite_migration::{M, Migrations};

use super::{ItemRecord, Status, Store, Tag};

/// Within the user's data folder.
const DATABASE_PATH: &str = "indexer/indexer.sqlite3";

/// Applied in order. Databases remember how many they have had, so only ever
/// append to this list, and never change a migration that has been released.
const MIGRATIONS: &[M] = &[M::up(include_str!(
    "../../migrations/0001_create_directories_and_tags.sql"
))];

/// Keeps items, as directories, and tags in an SQLite database.
pub struct SqliteStore {
    connection: Connection,
}

impl SqliteStore {
    /// Opens the user's own database.
    pub fn open_default() -> io::Result<Self> {
        let directory = dirs::data_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no user data folder"))?;
        Self::open(&directory.join(DATABASE_PATH))
    }

    /// Opens the database at `path`, which is created if it doesn't exist.
    fn open(path: &Path) -> io::Result<Self> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        Self::new(Connection::open(path).map_err(io::Error::other)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::new(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn new(mut connection: Connection) -> io::Result<Self> {
        Migrations::from_slice(MIGRATIONS)
            .to_latest(&mut connection)
            .map_err(io::Error::other)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(io::Error::other)?;
        Ok(Self { connection })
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
        let items = self.load_items().map_err(io::Error::other)?;
        let tags = self.load_tags().map_err(io::Error::other)?;
        Ok((items, tags))
    }

    fn add_item(&mut self, item: &ItemRecord) -> io::Result<()> {
        self.insert_item(item).map_err(io::Error::other)
    }

    fn add_tag(&mut self, tag: &Tag) -> io::Result<()> {
        self.insert_tag(tag).map_err(io::Error::other)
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
        assert!(SqliteStore::open(&path).is_err());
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
