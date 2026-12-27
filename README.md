# Indexer

A desktop app for keeping track of directories and organizing them with tags. It's written in Rust with [GPUI](https://gpui.rs).

The app is at an early stage. It has three pages:

- **Manage** lists your directories. You can add directories and tags, edit a directory's title and tags, process idle directories, disable directories and enable them again, and filter the list by status, tag and creation date.
- **Ask** and **History** are placeholders for now.

## Documents

The app looks for `.txt`, `.md` and `.json` files in each directory and its subfolders. It skips hidden files and folders, and symbolic links. To support another type, add its extension to `EXTENSIONS` in `src/domain/documents.rs`.

Each directory has a status:

| Status | Meaning |
|---|---|
| Enabled | All documents are registered. |
| Idle | Some documents aren't registered yet, or registered ones were deleted from the directory. |
| Disabled | The directory isn't checked. Disabling it removes its registered documents. |

Next to its path, each row shows how many of the documents in the directory are registered, such as "2 / 4 registered". Registered documents that were deleted from the directory are counted separately.

**Process** registers new documents and removes deleted ones. For now, only their names are saved. Each document is saved on its own, so if the app closes halfway, press **Process** again to continue with the rest.

The app checks directories when it starts, when you add or re-enable one, after processing, and when you return to its window.

If a directory's drive isn't mounted, its row says so. The directory keeps its status and documents, and can't be processed until you mount the drive again. This works on Linux and macOS.

**Process** is greyed out while a directory can't be read, such as when its folder is missing or its drive isn't mounted. Once that's solved, return to the app's window to check the directory again.

## Getting started

You need Rust 1.100 or later and a C compiler, which builds the bundled SQLite.

```sh
cargo run     # uses your own database, which starts empty
cargo mock    # uses sample data; nothing is saved
```

## Where data is kept

The app reads and saves its data through the `Store` trait in `src/application/ports.rs`, which has two providers:

| Provider | Used by | Keeps data in |
|---|---|---|
| `SqliteStore` | `cargo run` | `indexer/indexer.sqlite3` in your data folder |
| `MockStore` | `cargo mock` | Memory, until you close the app. It starts with the sample data in `mock/`. |

On Linux, the data folder is `$XDG_DATA_HOME`, or `~/.local/share` if that isn't set. To try the app with a separate database, set it to another folder:

```sh
XDG_DATA_HOME=/tmp/indexer-test cargo run
```

A directory can have up to five tags, and directories can share tags:

```mermaid
erDiagram
    directories ||--o{ directory_tags : has
    tags ||--o{ directory_tags : "is used in"
    directories ||--o{ documents : contains
```

### Changing the database schema

The app updates the database when it starts, using the SQL files in `migrations/`. To change the schema, add two files with the next number: `migrations/0005_add_notes.up.sql`, which makes the change, and `migrations/0005_add_notes.down.sql`, which undoes it.

The app uses [sqlx](https://github.com/launchbadge/sqlx) for this. Never edit a migration that's already committed, not even its comments, because the app refuses to open databases that ran the previous version of it.

You can also migrate the database without opening the app. Close the app first.

```sh
cargo migrate up      # applies all missing migrations
cargo migrate down    # undoes the last migration
```

Starting the app applies all migrations again, so `cargo migrate down` is for going back to an older version of the app. Run it before you switch, because the older version doesn't know how to undo newer migrations.

> [!WARNING]
> Undoing a migration deletes the data it made room for. Undoing the first one deletes all directories and tags. Close the app and copy the database first if you want to keep them. Include the files ending in `-wal` and `-shm` next to it, if there are any, as they can hold the latest changes.

## Development

```sh
cargo fmt
cargo clippy
cargo clippy --features mock
cargo test
```

| Path | Contents |
|---|---|
| `src/domain/` | Items, tags, documents and filters, and their rules |
| `src/application/` | What the app can do, and the traits for what it needs from outside |
| `src/adapters/ui.rs`, `src/adapters/ui/` | The window, the pages and shared interface components |
| `src/adapters/sqlite.rs`, `src/adapters/mock.rs` | The providers that keep data |
| `src/adapters/disk.rs` | Finding documents on disk |
| `src/main.rs` | Choosing the adapters, and the `migrate` command |
| `migrations/` | The database schema |
| `mock/` | Sample data |

The code follows hexagonal architecture: `domain` and `application` don't depend on GPUI, SQLite or the file system, and only `adapters` do.

`CLAUDE.md` describes the architecture and conventions in more detail.
