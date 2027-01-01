# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

SPSearch, a desktop app in Rust built directly on [GPUI](https://gpui.rs) 0.3 (`gpui` + `gpui_platform`), without a component library. Items, tags, settings, past queries, what the user did, and documents with their embedded chunks are kept in a local SQLite database.

## Commands

```sh
cargo mock                     # starts with the items and tags in mock/*.json; nothing is saved
cargo run                      # runs with the SQLite database in the user's data folder; embedding needs a Gemini API key, from Settings or GEMINI_API_KEY
cargo migrate up               # applies all missing migrations without opening the app
cargo migrate down             # undoes the last migration; undoing the first deletes all data
cargo clippy
cargo fmt
cargo test <name>              # single test, by name substring
cargo test live -- --ignored   # sends text to Gemini; needs GEMINI_API_KEY
```

`cargo mock` and `cargo run` open a window, so they need a display. To leave the user's own database alone, set `XDG_DATA_HOME` to another folder. Tests cover plain logic only, not drawing. GPUI's test helpers (`#[gpui::test]`, `TestAppContext`) need `gpui` as a dev-dependency with the `test-support` feature, which isn't set up.

To check rendering without a display, `gpui::HeadlessAppContext::with_platform` can dispatch input events and save screenshots. It needs `test-support` on `gpui`, `gpui_platform` and `gpui_renderer_wgpu`, with `gpui_renderer_wgpu::CosmicTextSystem` as the text system and `gpui_platform::current_headless_renderer` as the renderer.

## Architecture

The code follows hexagonal architecture (ports and adapters). Dependencies only point inwards, from `adapters` to `application` to `domain`:

| Layer | Contents | May depend on |
|---|---|---|
| `src/domain/` | Items, tags, documents, chunks, past queries, actions, `ItemFilter`, `Ranking` and their rules | The standard library and jiff, but no I/O |
| `src/application/` | `Catalog`, `ScanQueue` and the ports, which are the `Store`, `DocumentSource` and `Embedder` traits | `domain`, the standard library and jiff, but no I/O |
| `src/adapters/` | `ui` drives the app; `sqlite`, `mock`, `disk` and `gemini` implement the ports | Both, and any crate |
| `src/main.rs` | Chooses the adapters, and handles `migrate` | Everything |

- All layers are in one crate, so the compiler doesn't check this. `inner_layers_do_not_depend_on_outer_ones` in `src/integration_tests.rs` does, by looking for the names of all crates in `Cargo.toml` except jiff, and of ways to do I/O with the standard library. It only looks for names, so it can't find everything.
- Keep types of GPUI, sqlx and serde out of `domain` and `application`: text is `String` and colors are `Color`. Adapters convert them, such as `StatusName` in `sqlite` and `MockItem` in `mock`. GPUI's `SharedString` is only for the interface's own text.
- Adapters don't use each other. `ui::run` gets a function that loads the `Catalog`, so it doesn't know which store it has.
- There are no traits for what the UI calls. `Catalog`'s public methods are that boundary.
- `Catalog`'s own tests use `MockStore` and a fake `DocumentSource`. `stores_behave_the_same` in `src/integration_tests.rs` checks that `MockStore` works like `SqliteStore`, so extend it when `Store` changes.

- `Shell` (`src/adapters/ui.rs`) is the root view. It owns the `Entity<Sidebar<Page>>`, observes it, and renders the page given by `sidebar.selected()`. The sidebar is the only place the current page is stored. When the data can't be loaded, `ui::run` opens a window with `StartupError` instead.
- `src/adapters/ui/window_frame.rs` draws the window's buttons, and the areas to move and resize it with, as the app asks for client-side decorations. They're empty when `window_decorations()` is `Server`, such as on macOS. Every root view needs `header` and, as its last child, `ResizeHandles`; otherwise its window can't be moved, resized or closed with the mouse.
- `APP_ID` (`src/adapters/ui.rs`) must match the name of `assets/app/spsearch.desktop`, from which Linux desktops get the icon. The database is still in `indexer/`, the app's previous name, so that existing data is found.
- `assets/app/spsearch.svg` is the app's icon, and `spsearch.png` is made from it with `rsvg-convert`. The tray (`src/adapters/tray.rs`) asks for `spsearch-symbolic` by name, so that desktops recolor it for the panel, and sends the PNG in color for when that isn't installed.
- `Page` (`src/adapters/ui.rs`) defines each page's label and icon. A new variant must also be added to `Page::MAIN` or `Page::FOOTER`, the two parts of the sidebar, which the compiler doesn't check.
- `Sidebar<T>` (`src/adapters/ui/sidebar.rs`) is generic over the item id and knows nothing about `Page`. `SidebarTrigger` is a separate component that toggles a sidebar entity, so it can be placed anywhere in the window.
- `Manage` (`src/adapters/ui/manage.rs`) owns the `ItemFilter`, the open filter popover and the form for adding or editing an item. `ItemFilter` (`src/domain/filter.rs`) is meant to become a request: every change goes through `Manage::update_filter`, and `ItemFilter::matches` filters locally until then.
- `Catalog` (`src/application/catalog.rs`) holds all items and tags. `Shell` creates it as a GPUI entity, which `Ask`, `History`, `Results`, `Manage`, `ItemForm`, `Audit` and `Settings` share. It validates changes and saves them through the `Store` trait. Paths are unique among all items, including disabled ones, so enabling an item can't cause a duplicate. They must be absolute, and `create_item` saves them without trailing or repeated separators, so a directory can't be added twice with another spelling. They identify items and can't be edited. It also locks items while they're processed. Items and `ItemFilter` refer to tags by name.
- `Disk` (`src/adapters/disk.rs`) finds documents on disk, and `Scan::changes` (`src/domain/documents.rs`) compares them with the registered names. Neither knows the store or the pages. Failing to read something must never look like a deletion: `ScanError` leaves an item as it is, and documents in unreadable subfolders are kept. A drive can also be unmounted during a scan, so mount points are checked again at the end. Each item remembers its drive's mount point, because an unmounted drive usually leaves an empty folder behind. Mount points are recognized by device number, so bind mounts within one file system aren't.
- An item is `Idle` when documents have to be registered or removed, and `Enabled` otherwise. `Catalog::apply_scan` decides that; nothing else should switch between the two, apart from finishing processing.
- `Catalog::process_next` removes one document, or returns a `Step::Embed` job that reads, splits and embeds one. `Manage::process` runs the job on another thread and passes the result to `Catalog::finish_document`, which saves the document. It never starts without the user, and removes documents in short slices, as saving blocks the window.
- The `documents` table is the only checkpoint: to continue after an interruption, scan again and process what differs. Don't store a position. A document must therefore be saved in one transaction with all its chunks.
- While processing, a document that can't be read is skipped, so that it doesn't keep others from being processed. Everything else stops processing: a missing drive (`ReadError::Directory`), the embedder and the store.
- `split` (`src/domain/chunks.rs`) makes chunks that fit in the 8,192 tokens Gemini reads. Gemini cuts off longer text without an error.
- `Embedder` (`src/application/ports.rs`) has one provider per approach: `Gemini` (`src/adapters/gemini.rs`), and `MockEmbedder` for tests and the `mock` feature, which must never go online. `choose_embedder()` in `src/main.rs` picks one. `approach()` is saved with each chunk and must change with anything that makes embeddings impossible to compare. A registered document counts as done whatever its approach, so switching doesn't embed it again yet.
- `Gemini` sends one request per chunk within a batch, as it merges the parts of a single request into one embedding. This model has no `task_type`; what the text is for goes in its prefix, which differs between `embed` and `embed_query`. Changing the one for documents changes the approach.
- The database has no copy of a chunk's text, only its byte range in the text that `DocumentSource::read_document` returns. That isn't always the range in the file, as invalid UTF-8 is replaced. Before using a range, compare the hash with the one in `documents`: if it differs, the range may be wrong or not even at a character boundary.
- `Ask` (`src/adapters/ui/ask.rs`) finds documents but doesn't write answers. A search takes three steps, which the page shows as they happen: `Catalog::query_job`, `Catalog::ranking_job` and `Ranking::select`. All of them run on other threads. The task is kept in `State::Searching`, so leaving that state cancels the search.
- `Results` and `render_query` (`src/adapters/ui/results.rs`) show a query and what it found, for both `Ask` and `History`.
- Every finished search is saved with `Catalog::record_query`, even if it found nothing. `query_documents` refers to directories and document names rather than to `documents`, whose rows are deleted when an item is disabled, so that the history doesn't change. Opening a past query shows what was saved and doesn't search again.
- `Catalog::history` only holds the queries loaded so far. `History` (`src/adapters/ui/history.rs`) calls `load_history` when a row near the end is drawn. The next batch starts from the last id rather than from an offset, so new queries don't shift it. The user chooses the batch size in Settings.
- `Audit` (`src/adapters/ui/audit.rs`) lists `Catalog::actions`, which are loaded in batches like the history. An `Action` (`src/domain/audit.rs`) is something the user did, not the app: `Catalog::set_status` only gets one from `toggle_disabled`, not from scans or processing. `Store` methods that change items or tags save the action in the same transaction, so neither is saved alone. `start_processing` saves it before locking the item. Queries are recorded when they're sent, with `Catalog::record_search`, so failed and cancelled searches are included, unlike in the history.
- A new `ActionKind` needs a name in `ActionName` in `sqlite` and a migration that replaces the `actions` table, as its `kind` column only allows the known ones.
- `Ranking` (`src/domain/search.rs`) scores documents. A chunk matches if it's about as similar as the best one of all documents, as models differ in how similar they find unrelated texts. Further matches only add a limited bonus, so that long documents don't win by their length.
- `Store::chunks_job` streams chunks rather than returning them, as they may not fit in memory. `SqliteStore` reads them with a second, read-only connection, so this doesn't work with a database in memory. Only chunks made with the current approach are searched.
- `MockEmbedder` compares words, so searches with `cargo mock` only find documents that share words with the request. Process an item first.
- `Settings` (`src/adapters/ui/settings.rs`) saves the Gemini API key through `Catalog::set_api_key`, which also passes it to the embedder, so it's used from the next document on. Saved keys are preferred to `GEMINI_API_KEY`. The key isn't encrypted, so `SqliteStore` makes the database private before saving it. Never show or log it: `Catalog` only tells whether there is one.
- `Gemini::from_environment` prefers the key in the environment to the one in `.env`. It takes nothing else from that file, and doesn't add anything to the environment, as changing that isn't safe once there are other threads. When adding a variable, add it to `.env.template` too.
- Scans only compare names, not hashes, so editing a registered document doesn't update its chunks yet.
- `Manage` scans in the background. `ScanQueue` (`src/application/scan_queue.rs`) decides what comes next: up to `MAX_SCANS` at a time, starting with the rows in view. Any item without a `Catalog::check` is scanned automatically, so every scan has to leave one, even if it or the store fails. Scans start from `Catalog::scan_job`, which passes on the last known mount point.
- The rows are in a GPUI `list`, which only draws those in view and doesn't stretch them, so rows need `w_full`. `replace_rows` and `reveal_with_neighbors` in `src/adapters/ui/controls.rs` are shared with `History` and `Audit`. `Manage::update_shown` tells it which rows changed. Tab only reaches drawn rows, so `Manage::follow_focus` scrolls the rows next to the focused one into view; it needs each row's focus handle.
- The `Store` trait (`src/application/ports.rs`) keeps `ItemRecord`s and `Tag`s from `domain`. It's meant for every page; how the data is drawn stays with the pages. It has two providers, chosen by `open_store()` in `src/main.rs`: `SqliteStore` (`src/adapters/sqlite.rs`) by default and `MockStore` (`src/adapters/mock.rs`), which keeps changes in memory only, with the `mock` feature. `MockStore` is only compiled for tests and that feature, so run clippy with `--features mock` too.
- `MockStore` finds relative paths in `mock/items.json` within `mock/`, where there are sample documents.
- In the database, items are `directories`, `documents` holds the names registered for each, and `chunks` their embeddings, which are deleted with the document. `queries` holds past queries, and `query_documents` what each one found. `actions` holds what the user did, with copies of names and paths rather than links. `directory_tags` links them to `tags`, which directories share. `SqliteStore` sets `updated_at` when an item's title, tags or status changes; the app doesn't load it yet.
- `SqliteStore` uses sqlx, which is async, but waits for each query with `smol::block_on`, as `Store` isn't async. Saving therefore blocks the window. `save_quickly` makes that short with WAL mode and `synchronous = NORMAL`; SQLite doesn't wait for locks when switching to WAL, so it retries.
- `migrations/` holds the database schema as numbered pairs of SQL files, `.up.sql` and `.down.sql`. `sqlx::migrate!` embeds them, and they're applied when the database opens. Never edit a committed migration, not even its comments: sqlx compares checksums and refuses databases that ran it before. Add a new pair instead; the down file must restore the exact previous schema, which `each_migration_can_be_undone` checks. SQLite can only change a column's constraints by replacing the table; foreign keys are off during migrations to allow that and checked before committing. Test such a migration on a database with data.
- `migrate` in `src/adapters/sqlite.rs` runs all migrations in one transaction, because sqlx doesn't lock SQLite databases, so `-- no-transaction` migrations don't work. `adopt` converts databases from before the app used sqlx.
- `src/adapters/ui/text_input.rs` is adapted from GPUI's `input` example, since GPUI has no text field. It leaves Enter (`Confirm`) for a parent to handle. With `hidden()` it draws dots, so offsets in the text and in what's drawn differ; convert them with `displayed_offset` and `text_offset`. With `frameless()` a parent draws the field around it, as on the Ask page. With `multiline()` it wraps text and grows up to a fraction of the window's height; Shift+Enter starts a new line. `TextLayout` knows where each row is in both cases.
- `DateRangePicker` works in local time and emits `RangeChanged`; the filter stores UTC timestamps with an exclusive end. A new picker is created from the filter each time the popover opens.
- `src/adapters/ui/controls.rs` holds shared buttons, table rows, tooltips and `popover`, whose backdrop swallows the outside click so that clicking the trigger closes the popover instead of reopening it.

## Conventions

- No magic numbers. Colors go in `src/adapters/ui/theme.rs`; sizes are named constants, and sizes that depend on others are computed from them (see the top of `src/adapters/ui/sidebar.rs`). GPUI's named styles such as `text_sm` and `flex_1` are fine.
- In `src/adapters/ui/sidebar.rs`, use `px` for spacing rather than rem-based helpers like `p_2`: the collapsed width is derived from the padding and must fit exactly one icon.
- Icons are unmodified [Lucide](https://lucide.dev) 1.96.0 SVGs in `assets/icons/`, under their Lucide names. Get new ones from the same release tag of `lucide-icons/lucide`. They're embedded with `include_bytes!` and drawn with `svg().data(..)`, so no GPUI `AssetSource` is registered.

## GPUI reference

Calling `.hover()` twice on one element panics in debug builds, only when that element renders. Pick the color first and call it once.

The `gpui` skill in `.claude/skills/gpui` covers GPUI concepts, but parts of it describe `gpui-component` (`h_flex`, `v_flex`, `cx.theme()`), which this project doesn't use. When it disagrees with the compiler, check the crate source and its `examples/` under `~/.cargo/registry/src/*/gpui-0.3.0/`.
