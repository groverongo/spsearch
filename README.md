![SPSearch banner](docs/banner.jpeg)

# SPSearch

A desktop app for keeping track of directories and organizing them with tags. It's written in Rust with [GPUI](https://gpui.rs).

The app is at an early stage. It has five pages:

- **Manage** lists your directories. You can add directories and tags, edit a directory's title and tags, process idle directories, disable directories and enable them again, and filter the list by status, tag and creation date.
- **Ask** finds the documents that fit a request best. See [Searching](#searching).
- **Settings** has your Gemini API key, how many documents a search returns, and how many past queries History loads at a time, under **Semantic**. Under **Application**, it has what closing the window does. See [Running in the background](#running-in-the-background).
- **History** lists what you searched for, with how many documents each search found and when. Click one to see its results as they were then, without searching again. Searches are saved on your computer, unencrypted, and can't be deleted in the app yet.
- **Audit** lists what you did and when: adding, editing, processing, disabling and enabling directories, adding tags, and sending queries, including searches that failed or that you cancelled. Point at an entry about a directory to see its path. The list is kept like the history, unencrypted, and can't be deleted in the app yet. It starts with what you do after updating the app.

## Documents

The app looks for `.txt`, `.md` and `.json` files in each directory and its subfolders. It skips hidden files and folders, and symbolic links. Files whose path isn't valid UTF-8 can't be read. To support another type, add its extension to `EXTENSIONS` in `src/domain/documents.rs`.

Each directory has a status:

| Status | Meaning |
|---|---|
| Enabled | All documents are registered. |
| Idle | Some documents aren't registered yet, or registered ones were deleted from the directory. |
| Disabled | The directory isn't checked. Disabling it removes its registered documents. |

Next to its path, each row shows how many of the documents in the directory are registered, such as "2 / 4 registered". Registered documents that were deleted from the directory are counted separately.

**Process** registers new documents and removes deleted ones. To register a document, the app:

1. Reads its text and splits it into chunks of up to 2,000 characters, which overlap a little.
2. Embeds each chunk, which means turning it into numbers that can be compared to find similar text. This uses [Gemini Embedding 2](https://ai.google.dev/gemini-api/docs/embeddings).
3. Saves the document's name and a hash of the file, and where each chunk is in it with its embedding. The text itself isn't saved.

Each document is saved on its own, so if the app closes or embedding fails halfway, press **Process** again to continue with the rest. A document that can't be read is skipped, and its directory stays idle.

**Stop processing**, above the list or in the tray icon's menu, stops all directories being processed. What was saved until then is kept. A document that is being embedded at that moment is still sent to Google, but its result is dropped.

> [!IMPORTANT]
> Processing sends the names and text of your documents to Google. On the free tier of the Gemini API, Google may use them to improve its products. See the [pricing page](https://ai.google.dev/gemini-api/docs/pricing) for details and costs.

The app doesn't notice yet when a registered document is edited, so its chunks stay as they were. To update them, disable the directory, enable it again and process it.

The app checks directories when it starts, when you add or re-enable one, after processing, and when you return to its window.

If a directory's drive isn't mounted, its row says so. The directory keeps its status and documents, and can't be processed until you mount the drive again. This works on Linux and macOS.

**Process** is greyed out while a directory can't be read, such as when its folder is missing or its drive isn't mounted. Once that's solved, return to the app's window to check the directory again.

## Running in the background

Only one copy of the app runs at a time. Starting it again shows the window of the one that's running.

Closing the window keeps the app running, with an icon in the desktop's tray, so that processing goes on. The icon's menu shows how far processing is, and whether it stopped with an error. It can also open the window, stop processing or quit the app. Errors that happen while the window is closed are shown on **Manage** when you open it again.

When processing or a search ends, the app adds a notification to **Inbox**, whose entry in the sidebar shows how many are waiting to be dismissed. If the window is closed or you're in another one, the notification is also shown on the desktop. Click it to open **Inbox**.

To quit the app when you close the window instead, choose **Quit** under **Close window** in **Settings**. The app also quits when you close the window if the desktop can't show its tray icon, such as GNOME without an extension for it.

## Searching

On the **Ask** page, describe what you're looking for in up to 2,000 characters, and press Enter or **Search**. Shift+Enter starts a new line. Only processed documents can be found.

The app embeds your request with Gemini, compares it with all chunks on your computer, and lists the best documents. It doesn't write an answer. Each result has:

- A score. The chunk closest to your request decides most of it, and other close chunks raise it a little. It's for comparing results with each other, and doesn't say how likely a document is to be right.
- How many of its chunks match, which means that they're about as close as the best chunk of all documents.
- Buttons to open the document, or to show it in your file manager.

**New** clears the request, and cancels a search in progress. To change how many documents are listed, from 1 to 50, go to **Settings**. It's 10 at first.

> [!IMPORTANT]
> Searching sends your request to Google, under the same terms as processing.

## Getting started

You need Rust 1.100 or later and a C compiler, which builds the bundled SQLite and the encryption for connections.

```sh
cargo run     # uses your own database, which starts empty
cargo mock    # uses sample data; nothing is saved or sent
```

If the app is already running for the same data folder, such as a copy you installed, `cargo run` only shows that one's window and exits. Quit it from its tray icon first, or use a separate data folder, as in [Where data is kept](#where-data-is-kept). `cargo mock` always starts a new copy.

To process directories with `cargo run`, you need a [Gemini API key](https://aistudio.google.com/apikey). Enter it in the app under **Settings**. It's used from the next document on, without a restart.

For development, you can keep the key in `.env` instead, which Git ignores. Copy the template and enter your key there:

```sh
cp .env.template .env
```

The app reads `.env` when it starts, from the folder it's started in or the closest one above it that has one. You can also set `GEMINI_API_KEY` in the environment instead, which takes precedence over `.env`. A key saved in the settings takes precedence over both.

> [!NOTE]
> The key in the settings is saved in the app's database without encryption. On Linux and macOS, the app makes the database readable only by you when you save a key. Anyone who gets a copy of the database, such as from a backup, can read the key.

## Installing it on Linux

Desktops take the app's name and icon from its `.desktop` file, so they only show the icon once that's installed. This installs the app for your user, from the project's folder:

```sh
cargo install --path .
install -Dm644 assets/app/spsearch.desktop -t ~/.local/share/applications
install -Dm644 assets/app/spsearch.png -t ~/.local/share/icons/hicolor/512x512/apps
install -Dm644 assets/app/spsearch.svg -t ~/.local/share/icons/hicolor/scalable/apps
install -Dm644 assets/app/spsearch-symbolic.svg -t ~/.local/share/icons/hicolor/symbolic/apps
```

Cargo's `bin` folder, usually `~/.cargo/bin`, has to be in your desktop session's `PATH`.

The tray uses `spsearch-symbolic.svg`, which desktops recolor to match the panel. Until it's installed, the tray may show the icon in color, as a solid white or black shape, or not at all.

To change the app's icon, replace `assets/app/spsearch.svg`, create the PNG from it, and run the commands above again:

```sh
rsvg-convert -w 512 -h 512 assets/app/spsearch.svg -o assets/app/spsearch.png
```

### As a Fedora package

[`packaging/spsearch.spec`](packaging/spsearch.spec) describes an RPM package, which `dnf` can install for all users. Building it needs Rust 1.100 or later and these tools:

```sh
sudo dnf install rpm-build gcc desktop-file-utils libxkbcommon-devel
```

Then, from the project's folder:

```sh
mkdir -p target/rpm/SOURCES
git archive --prefix=spsearch-0.4.0/ -o target/rpm/SOURCES/spsearch-0.4.0.tar.gz HEAD
CARGO_BUILD_JOBS=4 rpmbuild -bb --define "_topdir $PWD/target/rpm" packaging/spsearch.spec
sudo dnf install ./target/rpm/RPMS/x86_64/spsearch-0.4.0-1.*.x86_64.rpm
```

- The package only has what's committed, as `git archive` packs `HEAD`.
- `CARGO_BUILD_JOBS` limits how many crates are compiled at once, as the build can otherwise run out of memory. Lower it if that still happens.
- For a new version, change it in `Cargo.toml`, in the spec and in the commands above.
- If you installed the app for your user before, remove that copy, as it may be used instead of the package:

  ```sh
  cargo uninstall spsearch
  rm ~/.local/share/applications/spsearch.desktop ~/.local/share/icons/hicolor/*/apps/spsearch{,-symbolic}.*
  ```

## Where data is kept

The app reads and saves its data through the `Store` trait in `src/application/ports.rs`, which has two providers:

| Provider | Used by | Keeps data in |
|---|---|---|
| `SqliteStore` | `cargo run` | `indexer/indexer.sqlite3` in your data folder, after the app's previous name |
| `MockStore` | `cargo mock` | Memory, until the app quits. It starts with the sample data in `mock/`. |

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
    documents ||--o{ chunks : "is split into"
```

The `settings` table stands on its own, with a name and a value for each setting. So does `actions`, with what the Audit page lists. It has copies of titles, names and paths, so later changes don't affect it.

The chunks of a document are kept in order, each with its embedding and where its text starts and ends. To get the text, the document has to be read again. If its SHA-256 hash is no longer the one in `documents`, it has changed and the chunks may be somewhere else. `approach` says how the embedding was made, such as `gemini-embedding-2/768`, as only embeddings made the same way can be compared.

### Changing the database schema

The app updates the database when it starts, using the SQL files in `migrations/`. To change the schema, add two files with the next number: `migrations/0009_add_notes.up.sql`, which makes the change, and `migrations/0009_add_notes.down.sql`, which undoes it.

The app uses [sqlx](https://github.com/launchbadge/sqlx) for this. Never edit a migration that's already committed, not even its comments, because the app refuses to open databases that ran the previous version of it.

You can also migrate the database without opening the app. Quit the app first, from its tray icon, as closing the window keeps it running. The command refuses to run while the app does, and the app shows an error instead of starting during a migration.

```sh
cargo migrate up      # applies all missing migrations
cargo migrate down    # undoes the last migration
```

Starting the app applies all migrations again, so `cargo migrate down` is for going back to an older version of the app. Run it before you switch, because the older version doesn't know how to undo newer migrations.

> [!WARNING]
> Undoing a migration deletes the data it made room for. Undoing the first one deletes all directories and tags. Quit the app and copy the database first if you want to keep them. Include the files ending in `-wal` and `-shm` next to it, if there are any, as they can hold the latest changes.

## Development

```sh
cargo fmt
cargo clippy
cargo clippy --features mock
cargo test
```

To check that Gemini still works as expected, set up your key and run `cargo test live -- --ignored`. This sends a few short sentences to it, and shows a notification on the desktop. To check only the notification, run `cargo test live_desktop -- --ignored`.

`cargo mock` starts with the notifications in `mock/notifications.json`, so the Inbox's badge shows. To see one on the desktop, process a directory and switch to another window before it finishes.

| Path | Contents |
|---|---|
| `src/domain/` | Items, tags, documents, chunks, filters and search results, and their rules |
| `src/application/` | What the app can do, and the traits for what it needs from outside |
| `assets/app/` | The app's icons and `.desktop` file |
| `packaging/` | The spec file for the Fedora package |
| `src/adapters/ui.rs`, `src/adapters/ui/` | The window, the pages and shared interface components |
| `src/adapters/sqlite.rs`, `src/adapters/mock.rs` | The providers that keep data |
| `src/adapters/disk.rs` | Finding and reading documents on disk |
| `src/adapters/gemini.rs` | Embedding documents and requests with Gemini |
| `src/adapters/instance.rs` | Making sure only one copy of the app runs |
| `src/adapters/tray.rs` | The tray icon and its menu |
| `src/adapters/desktop.rs` | Notifications on the desktop |
| `src/main.rs` | Choosing the adapters, and the `migrate` command |
| `migrations/` | The database schema |
| `mock/` | Sample data |

The code follows hexagonal architecture: `domain` and `application` don't depend on GPUI, SQLite, Gemini or the file system, and only `adapters` do.

`CLAUDE.md` describes the architecture and conventions in more detail.

## License

SPSearch is available under the [MIT License](LICENSE). The icons in `assets/icons/` are from [Lucide](https://lucide.dev) and have [their own license](assets/icons/LICENSE).
