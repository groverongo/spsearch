# Indexer

A desktop app for keeping track of directories and organizing them with tags. It's written in Rust with [GPUI](https://gpui.rs).

The app is at an early stage. It has three pages:

- **Manage** lists your directories. You can add directories and tags, edit a directory's title and tags, process idle directories, disable directories and enable them again, and filter the list by status, tag and creation date.
- **Ask** and **History** are placeholders for now.

Processing doesn't do anything yet either: it waits three seconds and then changes the directory from idle to enabled.

## Getting started

You need Rust 1.100 or later and a C compiler, which builds the bundled SQLite.

```sh
cargo run     # uses your own database, which starts empty
cargo mock    # uses sample data; nothing is saved
```

## Where data is kept

The app reads and saves its data through the `Store` trait in `src/store.rs`, which has two providers:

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
```

### Changing the database schema

The app updates the database when it starts, using the SQL files in `migrations/`. To change the schema, add two files with the next number: `migrations/0004_add_notes.up.sql`, which makes the change, and `migrations/0004_add_notes.down.sql`, which undoes it.

The app uses [sqlx](https://github.com/launchbadge/sqlx) for this. Never edit a migration that's already committed, not even its comments, because the app refuses to open databases that ran the previous version of it.

You can also migrate the database without opening the app. Close the app first.

```sh
cargo migrate up      # applies all missing migrations
cargo migrate down    # undoes the last migration
```

Starting the app applies all migrations again, so `cargo migrate down` is for going back to an older version of the app. Run it before you switch, because the older version doesn't know how to undo newer migrations.

> [!WARNING]
> Undoing a migration deletes the data it made room for. Undoing the first one deletes all directories and tags. Copy the database file first if you want to keep them.

## Development

```sh
cargo fmt
cargo clippy
cargo clippy --features mock
cargo test
```

| Path | Contents |
|---|---|
| `src/main.rs` | The window, the pages and the choice of provider |
| `src/store.rs`, `src/store/` | The data types and the providers, for use by any page |
| `src/manage.rs`, `src/manage/` | The Manage page |
| `src/sidebar.rs`, `src/controls.rs`, `src/text_input.rs` | Shared interface components |
| `src/theme.rs` | Colors |
| `migrations/` | The database schema |
| `mock/` | Sample data |

`CLAUDE.md` describes the architecture and conventions in more detail.
