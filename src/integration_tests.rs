//! Tests of the app together with its adapters, and of the borders between them.

use std::{
    fs,
    ops::Range,
    path::Path,
    time::{Duration, SystemTime},
};

use jiff::Timestamp;

use crate::{
    adapters::{
        disk::Disk,
        mock::{MockEmbedder, MockStore},
        sqlite::SqliteStore,
    },
    application::{
        Catalog, NewItem, Pending, Step,
        ports::{DocumentSource, Embedder, Store},
    },
    domain::{
        Action, ActionId, ActionKind, Chunk, Color, Document, DocumentMatch, FailureReason,
        FileStamp, FileState, Format, Formats, ItemRecord, Notification, NotificationId, QueryId,
        Status, Tag, TraceEvent, TraceKind,
    },
};

fn write_documents(directory: &Path, names: &[&str]) {
    for name in names {
        fs::write(directory.join(name), format!("Text of {name}")).unwrap();
    }
}

fn new_item(directory: &Path) -> NewItem {
    NewItem {
        title: "A".into(),
        path: directory.to_str().unwrap().into(),
        tags: Vec::new(),
        created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
    }
}

fn tag(name: &str) -> Tag {
    Tag {
        name: name.into(),
        description: "".into(),
        color: Color(0x01020304),
    }
}

/// Scans the item at `path` and prepares to process what was found.
fn start(catalog: &mut Catalog, path: &str) {
    let scan = catalog.scan_job(path)();
    catalog.start_processing(path).unwrap();
    catalog.plan_processing(path, scan).unwrap();
}

/// Returns whether there may be more to do.
fn take_step(catalog: &mut Catalog, path: &str) -> bool {
    match catalog.process_next(path).unwrap() {
        Step::Embed(job) => {
            catalog.finish_document(path, job()).unwrap();
            true
        }
        Step::Continue => true,
        Step::Done => false,
    }
}

#[test]
fn changes_are_still_there_after_a_restart() {
    let (data, directory) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_documents(directory.path(), &["1.md", "2.md"]);
    let open = || Catalog::load(SqliteStore::open_at(data.path()), Disk, MockEmbedder).unwrap();
    let assert_saved = |catalog: &Catalog| {
        let reopened = open();
        assert_eq!(reopened.items(), catalog.items());
        assert_eq!(reopened.tags(), catalog.tags());
    };

    let mut catalog = open();
    let new = new_item(directory.path());
    let path = new.path.clone();
    catalog.add_tag(tag("a")).unwrap();
    catalog.create_item(new).unwrap();
    assert_saved(&catalog);
    catalog
        .edit_item(&path, "New".into(), vec!["a".into()])
        .unwrap();
    assert_saved(&catalog);
    start(&mut catalog, &path);
    while take_step(&mut catalog, &path) {}
    assert_eq!(catalog.items()[0].document_count, 2);
    assert_eq!(catalog.items()[0].status, Status::Enabled);
    assert_saved(&catalog);
    // From enabled to disabled, and to idle.
    for _ in 0..2 {
        catalog.toggle_disabled(&path).unwrap();
        assert_eq!(catalog.items()[0].document_count, 0);
        assert_saved(&catalog);
    }
}

#[test]
fn interrupted_processing_continues_where_it_stopped() {
    let (data, directory) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_documents(directory.path(), &["1.md", "2.md", "3.md"]);
    let open = || Catalog::load(SqliteStore::open_at(data.path()), Disk, MockEmbedder).unwrap();

    let mut catalog = open();
    let new = new_item(directory.path());
    let path = new.path.clone();
    catalog.create_item(new).unwrap();
    start(&mut catalog, &path);
    assert!(take_step(&mut catalog, &path));
    assert!(take_step(&mut catalog, &path));
    let left = |catalog: &Catalog| catalog.check(&path).unwrap().clone().unwrap().new;
    assert_eq!(left(&catalog), 1);
    // As if the app had quit.
    drop(catalog);

    let mut catalog = open();
    assert!(!catalog.is_processing(&path));
    assert_eq!(catalog.items()[0].status, Status::Idle);
    assert_eq!(catalog.items()[0].document_count, 2);
    start(&mut catalog, &path);
    assert_eq!(left(&catalog), 1);
    while take_step(&mut catalog, &path) {}
    assert_eq!(catalog.items()[0].document_count, 3);
    assert_eq!(catalog.items()[0].status, Status::Enabled);
    assert_eq!(open().items(), catalog.items());

    let mut store = SqliteStore::open_at(data.path());
    for name in ["1.md", "2.md", "3.md"] {
        let (document, approaches) = store.document(&path, name).unwrap();
        assert_eq!(approaches, ["mock"]);
        // The chunks can be found in the file, which hasn't changed since.
        let contents = Disk.read_document(directory.path(), None, name).unwrap();
        assert_eq!(document.hash, contents.hash);
        let file = document.file.unwrap();
        assert_eq!(
            (file.stamp, file.hash),
            (contents.file.stamp, contents.file.hash)
        );
        let text = &contents.text[document.chunks[0].range.clone()];
        assert_eq!(text, format!("Text of {name}"));
        let embeddings = MockEmbedder.embed(name, &[text.to_owned()]).unwrap();
        assert_eq!(document.chunks[0].embedding, embeddings[0]);
    }
}

/// Makes the file at `path` look written `seconds` after 1970, long before it
/// was seen.
fn set_written(path: &Path, seconds: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    let written = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    file.set_modified(written).unwrap();
}

#[test]
fn modified_and_renamed_documents_are_found_and_processed_again() {
    const WRITTEN: u64 = 1_000_000_000;
    let (data, directory) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let names = ["1.md", "2.md", "3.md", "4.md"];
    write_documents(directory.path(), &names);
    let file = |name: &str| directory.path().join(name);
    for name in names {
        set_written(&file(name), WRITTEN);
    }
    let mut catalog = Catalog::load(SqliteStore::open_at(data.path()), Disk, MockEmbedder).unwrap();
    let new = new_item(directory.path());
    let path = new.path.clone();
    catalog.create_item(new).unwrap();
    start(&mut catalog, &path);
    while take_step(&mut catalog, &path) {}
    let rescan = |catalog: &mut Catalog| {
        let scan = catalog.scan_job(&path)();
        catalog.apply_scan(&path, scan).unwrap();
        (
            catalog.check(&path).unwrap().clone().unwrap(),
            catalog.items()[0].status,
        )
    };
    assert_eq!(rescan(&mut catalog), (Pending::default(), Status::Enabled));
    let document = |name| SqliteStore::open_at(data.path()).document(&path, name);
    let moved_chunks = document("3.md").unwrap().0.chunks;

    fs::write(file("1.md"), "Changed text of 1.md").unwrap();
    set_written(&file("1.md"), WRITTEN);
    // Only when it was written changed.
    set_written(&file("2.md"), WRITTEN + 1);
    fs::create_dir(file("sub")).unwrap();
    fs::rename(file("3.md"), file("sub/moved.md")).unwrap();
    let pending = Pending {
        modified: 1,
        renamed: 1,
        ..Pending::default()
    };
    assert_eq!(rescan(&mut catalog), (pending, Status::Idle));
    let touched = document("2.md").unwrap().0.file.unwrap();
    assert_eq!(
        touched.stamp,
        Disk.read_document(directory.path(), None, "2.md")
            .unwrap()
            .file
            .stamp
    );

    start(&mut catalog, &path);
    while take_step(&mut catalog, &path) {}
    assert_eq!(rescan(&mut catalog), (Pending::default(), Status::Enabled));
    assert_eq!(catalog.items()[0].document_count, 4);
    let (updated, _) = document("1.md").unwrap();
    let contents = Disk.read_document(directory.path(), None, "1.md").unwrap();
    assert_eq!(updated.hash, contents.hash);
    assert_eq!(
        &contents.text[updated.chunks[0].range.clone()],
        "Changed text of 1.md"
    );
    // Renamed documents keep their chunks.
    assert!(document("3.md").is_none());
    assert_eq!(document("sub/moved.md").unwrap().0.chunks, moved_chunks);
}

#[test]
fn documents_registered_for_cargo_mock_do_not_look_modified() {
    let mut catalog = Catalog::load(MockStore::new(), Disk, MockEmbedder).unwrap();
    let paths: Vec<_> = catalog
        .items()
        .iter()
        .map(|item| item.path.clone())
        .collect();
    for path in paths {
        let scan = catalog.scan_job(&path)();
        catalog.apply_scan(&path, scan).unwrap();
        if let Some(Ok(pending)) = catalog.check(&path) {
            assert_eq!((pending.modified, pending.renamed), (0, 0), "{path}");
        }
    }
}

#[cfg(unix)]
#[test]
fn scans_know_where_the_drive_was_mounted() {
    use crate::{
        application::EmbedError,
        domain::{ReadError, Scan, ScanError},
    };

    // Nothing is mounted here, so it's what an unmounted drive leaves behind.
    let directory = tempfile::tempdir().unwrap();
    let mut catalog = Catalog::load(MockStore::empty(), Disk, MockEmbedder).unwrap();
    let new = new_item(directory.path());
    let path = new.path.clone();
    catalog.create_item(new).unwrap();
    assert!(catalog.scan_job(&path)().is_ok());
    assert!(catalog.check_job(&path)().is_ok());

    let stamp = crate::domain::FileStamp {
        size: 0,
        modified: Timestamp::UNIX_EPOCH,
    };
    let mounted = Scan {
        names: [("a.md".into(), stamp)].into(),
        mount_point: Some(path.clone()),
        ..Scan::default()
    };
    catalog.apply_scan(&path, Ok(mounted.clone())).unwrap();
    let not_mounted = ScanError::NotMounted(path.clone());
    assert_eq!(catalog.scan_job(&path)(), Err(not_mounted.clone()));
    assert_eq!(catalog.check_job(&path)(), Err(not_mounted.clone()));

    // The drive can also go missing after the scan.
    catalog.start_processing(&path).unwrap();
    catalog.plan_processing(&path, Ok(mounted)).unwrap();
    let Step::Embed(job) = catalog.process_next(&path).unwrap() else {
        panic!("the document has to be read");
    };
    let Err(EmbedError::Read(error)) = job() else {
        panic!("there is nothing to read");
    };
    assert_eq!(error, ReadError::Directory(not_mounted));
}

/// The path, name and embedding of each chunk made with `approach`.
fn read_chunks(store: &dyn Store, approach: &str) -> Vec<(String, String, Vec<f32>)> {
    let mut chunks = Vec::new();
    store.chunks_job(approach)(&mut |chunk| {
        let (path, name) = (chunk.path.to_owned(), chunk.name.to_owned());
        chunks.push((path, name, chunk.embedding.to_vec()));
    })
    .unwrap();
    chunks
}

/// A file with the bytes that `hash` stands for, seen at some point in 2026.
fn file_state(hash: &[u8]) -> FileState {
    let time: Timestamp = "2026-12-27T07:21:20.043971094Z".parse().unwrap();
    FileState {
        stamp: FileStamp {
            size: hash.len() as u64,
            modified: time,
        },
        hash: hash.to_vec(),
        seen_at: time,
    }
}

/// The catalog's own tests use `MockStore`, so it has to work like the real one.
#[test]
fn stores_behave_the_same() {
    let item = |path: &str, tags: &[&str]| ItemRecord {
        title: "Title".into(),
        path: path.into(),
        tags: tags.iter().map(|tag| (*tag).into()).collect(),
        created_at: "2026-12-27T07:21:20.043971094Z".parse().unwrap(),
        status: Status::Idle,
        document_count: 0,
        mount_point: None,
    };
    let document = |name: &str, hash: &[u8], ranges: &[Range<usize>]| Document {
        name: name.into(),
        hash: hash.to_vec(),
        // Documents registered before files were kept have none.
        file: (!hash.is_empty()).then(|| file_state(hash)),
        chunks: ranges
            .iter()
            .map(|range| Chunk {
                range: range.clone(),
                embedding: vec![0.1, -1.0],
            })
            .collect(),
    };
    let found = |directory: &str, name: &str, score| DocumentMatch {
        directory: directory.into(),
        name: name.into(),
        score,
        matching_chunks: 1,
        chunk_count: 2,
    };
    // `/a` is disabled later on, which must not change this.
    let both = [found("/b", "1.md", 0.9), found("/a", "2.md", 0.3)];
    let partly_unknown = [found("/a", "1.md", 0.5), found("/unknown", "1.md", 0.1)];
    let sent = "2026-12-27T07:21:20.043971094Z".parse().unwrap();
    let empty = document("1.md", &[], &[]);
    let unknown = empty.clone();
    let first = document("2.md", &[1, 2], &[4..9, 0..5]);
    let second = document("2.md", &[3], &[0..1, 1..2]);
    let third = document("2.md", &[5], &[0..3, 3..4]);
    let unknown_third = third.clone();
    type Change = Box<dyn Fn(&mut dyn Store) -> std::io::Result<()>>;
    let (a, b) = (item("/a", &["2", "1"]), item("/b", &[]));
    // Whether each one should succeed.
    let changes: [(bool, Change); 58] = [
        (
            true,
            Box::new(|store| store.add_tag(&tag("2"), &Action::example()).map(drop)),
        ),
        (
            true,
            Box::new(|store| store.add_tag(&tag("1"), &Action::example()).map(drop)),
        ),
        (
            true,
            Box::new(move |store| store.add_item(&a, &Action::example()).map(drop)),
        ),
        (
            true,
            Box::new(move |store| store.add_item(&b, &Action::example()).map(drop)),
        ),
        (
            true,
            Box::new(|store| {
                store
                    .edit_item("/b", "New", &["1".into()], &Action::example())
                    .map(drop)
            }),
        ),
        (
            false,
            Box::new(|store| {
                store
                    .edit_item("/unknown", "New", &[], &Action::example())
                    .map(drop)
            }),
        ),
        (
            true,
            Box::new(|store| store.set_mount_point("/a", Some("/mnt"))),
        ),
        (
            false,
            Box::new(|store| store.set_mount_point("/unknown", None)),
        ),
        (
            true,
            Box::new(move |store| store.add_document("/a", &empty, "x")),
        ),
        (
            true,
            Box::new(move |store| store.add_document("/a", &first, "x")),
        ),
        (
            true,
            Box::new(move |store| store.add_query("first", sent, &both).map(drop)),
        ),
        (
            false,
            Box::new(move |store| store.add_query("no", sent, &partly_unknown).map(drop)),
        ),
        (
            true,
            Box::new(move |store| store.add_query("second", sent, &[]).map(drop)),
        ),
        // It's already registered, so it stays the same.
        (
            true,
            Box::new(move |store| store.add_document("/a", &second, "y")),
        ),
        (
            false,
            Box::new(move |store| store.add_document("/unknown", &unknown, "x")),
        ),
        (
            true,
            Box::new(move |store| store.replace_document("/a", &third, "y")),
        ),
        (
            false,
            Box::new(move |store| store.replace_document("/unknown", &unknown_third, "y")),
        ),
        (
            true,
            Box::new(|store| store.rename_document("/a", "2.md", "3.md", &file_state(b"x"))),
        ),
        (
            true,
            Box::new(|store| store.rename_document("/a", "3.md", "2.md", &file_state(b"yz"))),
        ),
        (
            true,
            Box::new(|store| store.rename_document("/a", "none.md", "4.md", &file_state(b"x"))),
        ),
        (
            true,
            Box::new(|store| store.rename_document("/unknown", "2.md", "4.md", &file_state(b"x"))),
        ),
        (
            true,
            Box::new(|store| {
                let files = [
                    ("1.md".into(), file_state(b"one")),
                    ("2.md".into(), file_state(b"two")),
                    ("none.md".into(), file_state(b"none")),
                ];
                store.confirm_files("/a", &files)
            }),
        ),
        (
            true,
            Box::new(|store| store.confirm_files("/unknown", &[("1.md".into(), file_state(b""))])),
        ),
        (
            true,
            Box::new(|store| {
                let kept = Action {
                    kind: ActionKind::KeepDocuments,
                    ..Action::example()
                };
                let files = [("2.md".into(), file_state(b"kept"))];
                store.keep_documents("/a", &files, &kept).map(drop)
            }),
        ),
        (
            true,
            Box::new(|store| {
                let files = [("1.md".into(), file_state(b"kept"))];
                store
                    .keep_documents("/unknown", &files, &Action::example())
                    .map(drop)
            }),
        ),
        // There is already a document with that name, so the other is removed.
        (
            true,
            Box::new(|store| store.rename_document("/a", "2.md", "1.md", &file_state(b"x"))),
        ),
        (true, Box::new(|store| store.remove_document("/a", "1.md"))),
        (true, Box::new(|store| store.remove_document("/b", "1.md"))),
        (
            true,
            Box::new(|store| store.remove_document("/unknown", "1.md")),
        ),
        (
            true,
            Box::new(|store| store.set_status("/a", Status::Enabled, None).map(drop)),
        ),
        (
            true,
            Box::new(|store| {
                store
                    .set_status("/a", Status::Disabled, Some(&Action::example()))
                    .map(drop)
            }),
        ),
        (
            false,
            Box::new(|store| {
                store
                    .set_status("/unknown", Status::Disabled, Some(&Action::example()))
                    .map(drop)
            }),
        ),
        (true, Box::new(|store| store.set_api_key(Some("first")))),
        (true, Box::new(|store| store.set_api_key(Some("second")))),
        (true, Box::new(|store| store.set_api_key(None))),
        (true, Box::new(|store| store.set_api_key(None))),
        (true, Box::new(|store| store.set_parallel_embeds(1))),
        (true, Box::new(|store| store.set_parallel_embeds(8))),
        (true, Box::new(|store| store.set_result_limit(5))),
        (true, Box::new(|store| store.set_result_limit(20))),
        (true, Box::new(|store| store.set_query_batch_size(10))),
        (true, Box::new(|store| store.set_query_batch_size(20))),
        (true, Box::new(|store| store.set_quit_on_close(true))),
        (true, Box::new(|store| store.set_quit_on_close(false))),
        (
            true,
            Box::new(|store| store.set_formats(Formats::default().with(Format::Pdf, true))),
        ),
        (
            true,
            Box::new(|store| store.set_formats(Formats::default())),
        ),
        (
            true,
            Box::new(|store| {
                let formats = Formats::default().with(Format::Xlsx, true);
                store.set_formats(formats.with(Format::Docx, true))
            }),
        ),
        (
            true,
            Box::new(move |store| store.add_query("first", sent, &[]).map(drop)),
        ),
        (
            true,
            Box::new(|store| store.add_action(&Action::example()).map(drop)),
        ),
        (
            true,
            Box::new(|store| {
                let notification = Notification {
                    action: Some(ActionId(1)),
                    ..Notification::example()
                };
                store.add_notification(&notification).map(drop)
            }),
        ),
        (
            true,
            Box::new(|store| store.add_notification(&Notification::example()).map(drop)),
        ),
        (
            true,
            Box::new(|store| store.remove_notification(NotificationId(2))),
        ),
        (
            true,
            Box::new(|store| store.remove_notification(NotificationId(99))),
        ),
        // Its action must exist.
        (
            false,
            Box::new(|store| {
                let notification = Notification {
                    action: Some(ActionId(999)),
                    ..Notification::example()
                };
                store.add_notification(&notification).map(drop)
            }),
        ),
        // It takes the id of the one just removed, as SQLite does.
        (
            true,
            Box::new(|store| store.add_notification(&Notification::example()).map(drop)),
        ),
        (
            true,
            Box::new(|store| {
                let failed = TraceEvent {
                    kind: TraceKind::Failed(FailureReason::Embedder),
                    ..TraceEvent::example(ActionId(1))
                };
                store.add_trace_events(&[TraceEvent::example(ActionId(1)), failed])
            }),
        ),
        (true, Box::new(|store| store.add_trace_events(&[]))),
        // None are kept if the action of one doesn't exist.
        (
            false,
            Box::new(|store| {
                let events = [ActionId(1), ActionId(999)].map(TraceEvent::example);
                store.add_trace_events(&events)
            }),
        ),
    ];

    // Chunks are read with another connection, so the database can't be in memory.
    let data = tempfile::tempdir().unwrap();
    let (mut mock, mut sqlite) = (MockStore::empty(), SqliteStore::open_at(data.path()));
    for (index, (succeeds, change)) in changes.iter().enumerate() {
        let succeeded = (change(&mut mock).is_ok(), change(&mut sqlite).is_ok());
        assert_eq!(succeeded, (*succeeds, *succeeds), "change {index}");
        assert_eq!(
            mock.load().unwrap(),
            sqlite.load().unwrap(),
            "change {index}"
        );
        let keys = (mock.api_key().unwrap(), sqlite.api_key().unwrap());
        assert_eq!(keys.0, keys.1, "change {index}");
        let parallel = (
            mock.parallel_embeds().unwrap(),
            sqlite.parallel_embeds().unwrap(),
        );
        assert_eq!(parallel.0, parallel.1, "change {index}");
        let limits = (mock.result_limit().unwrap(), sqlite.result_limit().unwrap());
        assert_eq!(limits.0, limits.1, "change {index}");
        let sizes = (mock.query_batch_size(), sqlite.query_batch_size());
        assert_eq!(sizes.0.unwrap(), sizes.1.unwrap(), "change {index}");
        let quits = (mock.quit_on_close(), sqlite.quit_on_close());
        assert_eq!(quits.0.unwrap(), quits.1.unwrap(), "change {index}");
        let formats = (mock.formats(), sqlite.formats());
        assert_eq!(formats.0.unwrap(), formats.1.unwrap(), "change {index}");
        for before in [None, Some(QueryId(2)), Some(QueryId(1))] {
            for limit in [1, 10] {
                let queries = (mock.queries(before, limit), sqlite.queries(before, limit));
                assert_eq!(queries.0.unwrap(), queries.1.unwrap(), "change {index}");
            }
        }
        for before in [None, Some(ActionId(3)), Some(ActionId(1))] {
            for limit in [1, 10] {
                let actions = (mock.actions(before, limit), sqlite.actions(before, limit));
                assert_eq!(actions.0.unwrap(), actions.1.unwrap(), "change {index}");
            }
        }
        for before in [None, Some(NotificationId(2)), Some(NotificationId(1))] {
            for limit in [1, 10] {
                let notifications = (
                    mock.notifications(before, limit),
                    sqlite.notifications(before, limit),
                );
                let (mock, sqlite) = (notifications.0.unwrap(), notifications.1.unwrap());
                assert_eq!(mock, sqlite, "change {index}");
            }
        }
        let counts = (mock.count_notifications(), sqlite.count_notifications());
        assert_eq!(counts.0.unwrap(), counts.1.unwrap(), "change {index}");
        for action in [1, 2, 999].map(ActionId) {
            let events = (mock.trace_events(action), sqlite.trace_events(action));
            assert_eq!(events.0.unwrap(), events.1.unwrap(), "change {index}");
        }
        for id in [1, 2, 3].map(QueryId) {
            let found = (mock.query_documents(id), sqlite.query_documents(id));
            assert_eq!(found.0.unwrap(), found.1.unwrap(), "change {index}");
        }
        for approach in ["x", "y"] {
            let chunks = (read_chunks(&mock, approach), read_chunks(&sqlite, approach));
            assert_eq!(chunks.0, chunks.1, "change {index}");
        }
        for path in ["/a", "/b", "/unknown"] {
            let documents = (mock.documents(path), sqlite.documents(path));
            assert_eq!(documents.0.unwrap(), documents.1.unwrap(), "change {index}");
            for name in ["1.md", "2.md"] {
                let documents = (mock.document(path, name), sqlite.document(path, name));
                assert_eq!(documents.0, documents.1, "change {index}");
            }
        }
    }
}

/// The names of all crates in `Cargo.toml`, as written in code.
fn dependencies() -> Vec<String> {
    let mut names = Vec::new();
    let mut is_dependency = false;
    for line in include_str!("../Cargo.toml").lines() {
        if line.starts_with('[') {
            is_dependency = line.ends_with("dependencies]");
        } else if is_dependency && let Some((name, _)) = line.split_once('=') {
            names.push(name.trim().replace('-', "_"));
        }
    }
    names
}

/// The compiler doesn't check this, as all layers are in one crate. This only
/// looks for names, so it can't find everything.
#[test]
fn inner_layers_do_not_depend_on_outer_ones() {
    const ALLOWED_CRATE: &str = "jiff";
    /// Besides crates, these are ways to reach the system with the standard
    /// library.
    const OUTSIDE: [&str; 9] = [
        "adapters",
        "canonicalize",
        "env",
        "exists",
        "fs",
        "metadata",
        "net",
        "process",
        "read_dir",
    ];
    /// Crates named like methods of the standard library, such as
    /// `Iterator::zip`. They're only recognized in paths, such as `zip::`.
    const NAMED_LIKE_METHODS: [&str; 1] = ["zip"];
    let mut outside = dependencies();
    assert!(outside.iter().any(|name| name == "gpui_platform"));
    outside.retain(|name| name != ALLOWED_CRATE && !NAMED_LIKE_METHODS.contains(&name.as_str()));
    outside.extend(OUTSIDE.map(String::from));

    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (layer, also_outside) in [("domain", Some("application")), ("application", None)] {
        let mut files = vec![source.join(layer).with_extension("rs")];
        let entries = fs::read_dir(source.join(layer)).unwrap();
        files.extend(entries.map(|entry| entry.unwrap().path()));
        for file in files {
            let code = fs::read_to_string(&file).unwrap();
            // Tests may use adapters.
            let code = code.split("#[cfg(test)]\nmod tests").next().unwrap();
            let lines = code.lines();
            let code: Vec<_> = lines
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect();
            let code = code.join("\n");
            // Every other part is a string, such as a message for the user.
            let words = code
                .split('"')
                .step_by(2)
                .flat_map(|code| code.split(|c: char| !c.is_alphanumeric() && c != '_'));
            let mut forbidden: Vec<_> = words
                .filter(|word| {
                    outside.iter().any(|name| name == word) || also_outside == Some(*word)
                })
                .collect();
            let paths = NAMED_LIKE_METHODS.into_iter();
            forbidden.extend(paths.filter(|name| code.contains(&format!("{name}::"))));
            assert!(forbidden.is_empty(), "{}: {forbidden:?}", file.display());
        }
    }
}

/// Every kind of step, with each of the reasons that a job failed. `number`
/// doesn't compile when a kind or a reason is added, and then the test that
/// uses this fails until it's listed here.
fn all_trace_kinds() -> Vec<TraceKind> {
    use FailureReason::*;
    use TraceKind::*;
    vec![
        Started,
        Scanned,
        DocumentRegistered,
        DocumentUpdated,
        DocumentRenamed,
        DocumentRemoved,
        DocumentSkipped,
        Finished,
        Failed(Scan),
        Failed(UnreadableDocuments),
        Failed(MissingDirectory),
        Failed(Embedder),
        Failed(Store),
        Interrupted,
        QuerySent,
        QueryAnalyzed,
        Compared,
        Selected,
        SearchFailed,
        Cancelled,
    ]
}

/// The position of `kind` in [`all_trace_kinds`].
fn number(kind: TraceKind) -> usize {
    use FailureReason::*;
    use TraceKind::*;
    match kind {
        Started => 0,
        Scanned => 1,
        DocumentRegistered => 2,
        DocumentUpdated => 3,
        DocumentRenamed => 4,
        DocumentRemoved => 5,
        DocumentSkipped => 6,
        Finished => 7,
        Failed(Scan) => 8,
        Failed(UnreadableDocuments) => 9,
        Failed(MissingDirectory) => 10,
        Failed(Embedder) => 11,
        Failed(Store) => 12,
        Interrupted => 13,
        QuerySent => 14,
        QueryAnalyzed => 15,
        Compared => 16,
        Selected => 17,
        SearchFailed => 18,
        Cancelled => 19,
    }
}

#[test]
fn every_kind_of_step_is_kept_as_it_was_and_in_order_for_each_job() {
    let kinds = all_trace_kinds();
    let numbers: Vec<_> = kinds.iter().map(|kind| number(*kind)).collect();
    assert_eq!(numbers, (0..kinds.len()).collect::<Vec<_>>());

    // Two jobs whose steps arrive mixed together, in several batches, at times
    // with nanoseconds.
    let start = Timestamp::from_nanosecond(1_767_225_600_123_456_789).unwrap();
    let steps: Vec<(ActionId, TraceEvent)> = kinds
        .iter()
        .enumerate()
        .map(|(at, kind)| {
            let action = ActionId(1 + (at % 2) as i64);
            let event = TraceEvent {
                action,
                kind: *kind,
                message: format!("Step {at}, “with” an é"),
                created_at: start + std::time::Duration::from_nanos(at as u64 * 1_000_003),
            };
            (action, event)
        })
        .collect();

    let data = tempfile::tempdir().unwrap();
    let mut mock = MockStore::empty();
    let mut sqlite = SqliteStore::open_at(data.path());
    let stores: [&mut dyn Store; 2] = [&mut mock, &mut sqlite];
    for store in stores {
        for _ in 0..2 {
            store.add_action(&Action::example()).unwrap();
        }
        for batch in steps.chunks(5) {
            let events: Vec<_> = batch.iter().map(|(_, event)| event.clone()).collect();
            store.add_trace_events(&events).unwrap();
        }
        for action in [ActionId(1), ActionId(2)] {
            let expected: Vec<_> = steps
                .iter()
                .filter(|(of, _)| *of == action)
                .map(|(_, event)| event.clone())
                .collect();
            assert_eq!(store.trace_events(action).unwrap(), expected);
        }
    }
}
