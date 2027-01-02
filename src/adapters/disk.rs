mod extract;

use std::{
    fs,
    io::{self, Read},
    path::Path,
};

use jiff::Timestamp;
use sha2::{Digest, Sha256};
use walkdir::{DirEntry, WalkDir};

use crate::{
    application::ports::DocumentSource,
    domain::{Contents, FileStamp, FileState, Format, ReadError, Scan, ScanError, is_document},
};

/// How much of a file is read at a time to hash it.
const HASH_BUFFER_BYTES: usize = 64 * 1024;

/// Finds documents in directories on disk.
pub struct Disk;

impl DocumentSource for Disk {
    fn check_directory(
        &self,
        directory: &Path,
        mount_point: Option<&str>,
    ) -> Result<(), ScanError> {
        check_directory_with(directory, mount_point, is_mount_point)
    }

    /// Leaves out hidden files and folders, and symbolic links.
    fn scan(&self, directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError> {
        scan_with(directory, mount_point, is_mount_point)
    }

    fn hash_file(
        &self,
        directory: &Path,
        mount_point: Option<&str>,
        name: &str,
    ) -> Result<Vec<u8>, ReadError> {
        // Read in parts, as only documents being processed need to be whole.
        let hash = fs::File::open(directory.join(name)).and_then(|mut file| {
            let mut hasher = Sha256::new();
            let mut buffer = vec![0; HASH_BUFFER_BYTES];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) => return Ok(hasher.finalize().to_vec()),
                    Ok(read) => hasher.update(&buffer[..read]),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
        });
        // An unmounted drive looks as if the document had been deleted.
        self.check_directory(directory, mount_point)
            .map_err(ReadError::Directory)?;
        hash.map_err(|error| ReadError::Document(error.to_string()))
    }

    fn read_document(
        &self,
        directory: &Path,
        mount_point: Option<&str>,
        name: &str,
    ) -> Result<Contents, ReadError> {
        let seen_at = Timestamp::now();
        let file = directory.join(name);
        // Taken before reading, so that a change while it's read shows next time.
        let stamp = fs::metadata(&file).and_then(|metadata| stamp_of(&metadata));
        let bytes = fs::read(&file);
        // An unmounted drive looks as if the document had been deleted.
        self.check_directory(directory, mount_point)
            .map_err(ReadError::Directory)?;
        let unreadable = |error: io::Error| ReadError::Document(error.to_string());
        let (stamp, bytes) = (stamp.map_err(unreadable)?, bytes.map_err(unreadable)?);
        let format = Format::of(Path::new(name)).unwrap_or(Format::Text);
        let text = extract::extract(format, &bytes).map_err(ReadError::Document)?;
        let file_hash = Sha256::digest(&bytes).to_vec();
        // Chunks are positions in the text, so the hash must change with it. That
        // of text files is of their bytes, as it always was, so that documents
        // registered before don't look changed. Other files could give other text
        // once extraction changes.
        let hash = match format {
            Format::Text => file_hash.clone(),
            _ => Sha256::digest(text.as_bytes()).to_vec(),
        };
        Ok(Contents {
            text,
            hash,
            file: FileState {
                stamp,
                hash: file_hash,
                seen_at,
            },
        })
    }
}

/// What `metadata` tells about its file.
fn stamp_of(metadata: &fs::Metadata) -> io::Result<FileStamp> {
    let modified = Timestamp::try_from(metadata.modified()?).map_err(io::Error::other)?;
    Ok(FileStamp {
        size: metadata.len(),
        modified,
    })
}

impl From<io::Error> for ScanError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            _ => Self::Unreadable(error.to_string()),
        }
    }
}

fn check_directory_with(
    directory: &Path,
    mount_point: Option<&str>,
    is_mount_point: impl Fn(&Path) -> bool,
) -> Result<(), ScanError> {
    if let Some(mount_point) = mount_point
        && !is_mount_point(Path::new(mount_point))
    {
        return Err(ScanError::NotMounted(mount_point.to_owned()));
    }
    fs::read_dir(directory)?;
    Ok(())
}

/// Lets tests unmount drives halfway, through `is_mount_point`.
fn scan_with(
    directory: &Path,
    mount_point: Option<&str>,
    is_mount_point: impl Fn(&Path) -> bool,
) -> Result<Scan, ScanError> {
    let started_at = Timestamp::now();
    check_directory_with(directory, mount_point, &is_mount_point)?;
    let mut scan = Scan {
        mount_point: find_mount_point(directory, &is_mount_point)?,
        started_at,
        ..Scan::default()
    };
    // What can't be read is spelled the same way as names, or the documents in
    // it wouldn't be recognized.
    let relative = |path: &Path| {
        let path = path.strip_prefix(directory).unwrap_or(path);
        path.to_string_lossy().into_owned()
    };
    let is_shown = |entry: &DirEntry| entry.depth() == 0 || !is_hidden(entry);
    for entry in WalkDir::new(directory).into_iter().filter_entry(is_shown) {
        match entry {
            Ok(entry) if entry.file_type().is_file() && is_document(entry.path()) => {
                let name = relative(entry.path());
                // Names have to be UTF-8. Other files couldn't be found again
                // by their names to read them.
                let stamp = entry.metadata().map_err(io::Error::from);
                match stamp.and_then(|metadata| stamp_of(&metadata)) {
                    Ok(stamp) if entry.path().to_str().is_some() => {
                        scan.names.insert(name, stamp);
                    }
                    _ => scan.unreadable.push(name.into()),
                }
            }
            Ok(_) => {}
            // An empty path stands for the whole directory.
            Err(error) => scan
                .unreadable
                .push(error.path().map(relative).unwrap_or_default().into()),
        }
    }
    // The drive may have been unmounted in the meantime. If that was before its
    // mount point was looked up, only the previous one tells.
    for mount_point in [mount_point, scan.mount_point.as_deref()] {
        check_directory_with(directory, mount_point, &is_mount_point)?;
    }
    Ok(scan)
}

fn is_hidden(entry: &DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

/// The folder at which the drive with `path` is mounted. This is only known on
/// Unix; elsewhere, directories on a missing drive aren't found.
#[cfg(unix)]
fn find_mount_point(
    path: &Path,
    is_mount_point: impl Fn(&Path) -> bool,
) -> io::Result<Option<String>> {
    // The mount point is above what links lead to rather than above the links.
    let path = path.canonicalize()?;
    let mount_point = path.ancestors().find(|path| is_mount_point(path));
    Ok(mount_point.map(|path| path.to_string_lossy().into_owned()))
}

#[cfg(not(unix))]
fn find_mount_point(_: &Path, _: impl Fn(&Path) -> bool) -> io::Result<Option<String>> {
    Ok(None)
}

/// Whether `path` is on another device than the folder it's in.
#[cfg(unix)]
fn is_mount_point(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Some(parent) = path.parent() else {
        // The root is always mounted.
        return true;
    };
    match (fs::metadata(path), fs::metadata(parent)) {
        (Ok(path), Ok(parent)) => path.dev() != parent.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_mount_point(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::domain::Registered;

    fn scan(directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError> {
        Disk.scan(directory, mount_point)
    }

    fn names(names: &[&'static str]) -> HashSet<String> {
        names.iter().map(|name| (*name).into()).collect()
    }

    fn names_of(scan: &Scan) -> HashSet<String> {
        scan.names.keys().cloned().collect()
    }

    fn directory_with(files: &[&str]) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        for file in files {
            let path = directory.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        directory
    }

    #[test]
    fn documents_are_found_by_extension_in_all_subfolders() {
        let directory = directory_with(&[
            "a.txt",
            "B.MD",
            "sub/a.txt",
            "sub/deeper/c.md",
            "d.json",
            "e.jsonl",
            "photo.png",
            "txt",
            "a.txt.bak",
            ".hidden.md",
            ".git/d.md",
        ]);
        // A folder can be called like a document.
        fs::create_dir(directory.path().join("folder.md")).unwrap();

        let scan = scan(directory.path(), None).unwrap();
        let expected = names(&["a.txt", "B.MD", "sub/a.txt", "sub/deeper/c.md", "d.json"]);
        assert_eq!(names_of(&scan), expected);
        assert!(scan.unreadable.is_empty());
    }

    #[test]
    fn scans_tell_what_files_are_like_without_reading_them() {
        let directory = directory_with(&[]);
        fs::write(directory.path().join("a.md"), "abc").unwrap();
        let before = Timestamp::now();
        let scan = scan(directory.path(), None).unwrap();
        let contents = Disk.read_document(directory.path(), None, "a.md").unwrap();
        assert_eq!(scan.names["a.md"], contents.file.stamp);
        assert_eq!(scan.names["a.md"].size, 3);
        assert!(scan.started_at >= before && scan.started_at <= contents.file.seen_at);
        assert!(scan.hashes.is_empty());
    }

    #[test]
    fn files_are_hashed_as_they_are_read() {
        let directory = directory_with(&[]);
        // Longer than what is read at a time.
        let bytes: Vec<u8> = (0..HASH_BUFFER_BYTES * 2 + 1).map(|i| i as u8).collect();
        fs::write(directory.path().join("a.md"), &bytes).unwrap();
        let hash = Disk.hash_file(directory.path(), None, "a.md");
        assert_eq!(hash, Ok(Sha256::digest(&bytes).to_vec()));
        let read = Disk.read_document(directory.path(), None, "a.md").unwrap();
        assert_eq!(hash.unwrap(), read.file.hash);

        let missing = Disk.hash_file(directory.path(), None, "missing.md");
        assert!(matches!(missing, Err(ReadError::Document(_))));
        let gone = directory.path().join("gone");
        assert_eq!(
            Disk.hash_file(&gone, None, "a.md"),
            Err(ReadError::Directory(ScanError::NotFound))
        );
    }

    #[test]
    fn hidden_directories_can_be_scanned_themselves() {
        let directory = directory_with(&[".notes/a.md"]);
        let scan = scan(&directory.path().join(".notes"), None).unwrap();
        assert_eq!(names_of(&scan), names(&["a.md"]));
    }

    #[test]
    fn missing_folders_and_files_cannot_be_scanned() {
        let directory = directory_with(&["a.md"]);
        let missing = scan(&directory.path().join("missing"), None);
        assert_eq!(missing, Err(ScanError::NotFound));
        let file = scan(&directory.path().join("a.md"), None);
        assert!(matches!(file, Err(ScanError::Unreadable(_))), "{file:?}");
    }

    #[test]
    fn documents_are_read_even_if_their_text_is_not_valid() {
        let directory = directory_with(&["sub/a.txt"]);
        let read = |name| Disk.read_document(directory.path(), None, name);
        fs::write(directory.path().join("sub/a.txt"), b"caf\xE9 \xC3\xA9").unwrap();
        assert_eq!(read("sub/a.txt").unwrap().text, "caf\u{FFFD} é");
        assert!(matches!(read("missing.md"), Err(ReadError::Document(_))));

        let missing = directory.path().join("missing");
        assert_eq!(
            Disk.read_document(&missing, None, "a.md"),
            Err(ReadError::Directory(ScanError::NotFound))
        );
    }

    #[test]
    fn documents_are_hashed_with_sha_256() {
        let directory = directory_with(&["a.md"]);
        let hash = |contents: &str| {
            fs::write(directory.path().join("a.md"), contents).unwrap();
            let contents = Disk.read_document(directory.path(), None, "a.md");
            contents.unwrap().hash
        };
        // The database keeps these, so they mustn't change.
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let digits = hash("abc").into_iter().map(|byte| format!("{byte:02x}"));
        assert_eq!(digits.collect::<String>(), expected);
        assert_ne!(hash("abc"), hash("abd"));
    }

    #[test]
    fn what_the_file_was_like_is_read_with_it() {
        let directory = directory_with(&[]);
        let file = directory.path().join("a.md");
        fs::write(&file, "abc").unwrap();
        let before = Timestamp::now();
        let contents = Disk.read_document(directory.path(), None, "a.md").unwrap();
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        let expected = FileStamp {
            size: 3,
            modified: Timestamp::try_from(modified).unwrap(),
        };
        assert_eq!(contents.file.stamp, expected);
        assert_eq!(contents.file.hash, contents.hash);
        assert!(contents.file.seen_at >= before);

        // Other files are hashed as they are, not only their text.
        let word = extract::tests::docx_with("<w:p><w:r><w:t>Word</w:t></w:r></w:p>");
        fs::write(directory.path().join("b.docx"), &word).unwrap();
        let contents = Disk
            .read_document(directory.path(), None, "b.docx")
            .unwrap();
        assert_eq!(contents.file.hash, Sha256::digest(&word).to_vec());
        assert_ne!(contents.file.hash, contents.hash);
    }

    #[test]
    fn the_text_of_other_formats_is_extracted_and_hashed() {
        let directory = directory_with(&[]);
        let write = |name: &str, bytes: &[u8]| fs::write(directory.path().join(name), bytes);
        write(
            "a.docx",
            &extract::tests::docx_with("<w:p><w:r><w:t>Word</w:t></w:r></w:p>"),
        )
        .unwrap();
        write("b.xlsx", &extract::tests::xlsx_with(&[&["Cell"]])).unwrap();
        write("c.pdf", &pdf_with("Portable")).unwrap();
        write("broken.pdf", b"not a pdf").unwrap();
        let read = |name| Disk.read_document(directory.path(), None, name);

        let word = read("a.docx").unwrap();
        assert_eq!(word.text, "Word\n");
        assert_eq!(word.hash, Sha256::digest(b"Word\n").to_vec());
        assert_eq!(read("b.xlsx").unwrap().text, "Sheet1\nCell\n");
        assert!(read("c.pdf").unwrap().text.contains("Portable"));
        // Only the document is skipped, not the directory.
        assert!(matches!(read("broken.pdf"), Err(ReadError::Document(_))));
    }

    #[test]
    fn the_samples_for_cargo_mock_can_be_read() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("mock/directories");
        for (name, expected) in [
            ("downloads/guide.pdf", "Add a folder on the Manage page"),
            (
                "reports/budget.xlsx",
                "Budget 2026\nQuarter\tBudget\tSpent\tNotes\nQ1\t12000",
            ),
            (
                "meetings/2026-11-05.docx",
                "Planning meeting, 5 November 2026\n",
            ),
        ] {
            let contents = Disk.read_document(&samples, None, name).unwrap();
            assert!(
                contents.text.contains(expected),
                "{name}: {:?}",
                contents.text
            );
        }
    }

    /// A PDF with one page that says `text` in a standard font.
    fn pdf_with(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_owned(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").as_bytes());
        }
        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        );
        pdf.extend(trailer.as_bytes());
        pdf
    }

    #[cfg(unix)]
    #[test]
    fn documents_on_unmounted_drives_are_not_mistaken_for_deleted_ones() {
        // Nothing is mounted here, so it's what an unmounted drive leaves behind.
        let directory = directory_with(&["a.md"]);
        let mount_point = directory.path().to_str().unwrap();
        let not_mounted = ScanError::NotMounted(mount_point.to_owned());
        for name in ["a.md", "missing.md"] {
            assert_eq!(
                Disk.read_document(directory.path(), Some(mount_point), name),
                Err(ReadError::Directory(not_mounted.clone()))
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_within_a_directory() {
        use std::os::unix::fs::symlink;

        let directory = directory_with(&["real/a.md"]);
        let real = directory.path().join("real");
        symlink(&real, real.join("loop")).unwrap();
        symlink(real.join("a.md"), real.join("link.md")).unwrap();
        let link = directory.path().join("link");
        symlink(&real, &link).unwrap();
        // The directory itself can be a link.
        assert_eq!(names_of(&scan(&link, None).unwrap()), names(&["a.md"]));
    }

    #[cfg(unix)]
    #[test]
    fn unmounted_drives_are_not_scanned() {
        let directory = directory_with(&["drive/a.md"]);
        // Nothing is mounted here, so it's what an unmounted drive leaves behind.
        let drive = directory.path().join("drive");
        let mount_point = drive.to_str().unwrap();
        for scanned in [drive.clone(), drive.join("missing")] {
            assert_eq!(
                scan(&scanned, Some(mount_point)),
                Err(ScanError::NotMounted(mount_point.to_owned()))
            );
        }

        let found = scan(&drive, None).unwrap().mount_point.unwrap();
        assert!(directory.path().starts_with(found.as_str()), "{found}");
        assert!(scan(&drive, Some(&found)).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mount_points_are_recognized() {
        assert!(is_mount_point(Path::new("/")));
        assert!(is_mount_point(Path::new("/proc")));
        assert!(!is_mount_point(Path::new("/proc/self")));
        assert!(!is_mount_point(Path::new("/missing")));
        let found = find_mount_point(Path::new("/proc/sys/kernel"), is_mount_point);
        assert_eq!(found.unwrap(), Some("/proc".into()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scans_do_not_delete_documents_they_cannot_read() {
        use std::os::unix::fs::PermissionsExt;

        const LOCKED: u32 = 0o000;
        const UNLOCKED: u32 = 0o700;
        let directory = directory_with(&["a.md", "sub/b.md"]);
        let folder = directory.path().join("sub");
        let registered: HashMap<_, _> = scan(directory.path(), None)
            .unwrap()
            .names
            .into_keys()
            .map(|name| (name, Registered::default()))
            .collect();
        assert_eq!(registered.len(), 2);

        fs::set_permissions(&folder, fs::Permissions::from_mode(LOCKED)).unwrap();
        // Root can read everything.
        let is_locked = fs::read_dir(&folder).is_err();
        let scan = scan(directory.path(), None);
        fs::set_permissions(&folder, fs::Permissions::from_mode(UNLOCKED)).unwrap();
        let scan = scan.unwrap();
        assert_eq!(scan.unreadable.len(), usize::from(is_locked));
        assert_eq!(
            scan.changes(&registered, crate::domain::Formats::default()),
            Default::default()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn documents_with_names_that_are_not_utf_8_are_unreadable() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let directory = directory_with(&["a.md"]);
        let invalid = |name| directory.path().join(OsStr::from_bytes(name));
        fs::write(invalid(b"caf\xE9.md"), "").unwrap();
        // This isn't a document, so it doesn't matter.
        fs::write(invalid(b"caf\xE9.png"), "").unwrap();
        fs::create_dir(invalid(b"\xE9t\xE9")).unwrap();
        fs::write(invalid(b"\xE9t\xE9/b.md"), "").unwrap();

        let mut scan = scan(directory.path(), None).unwrap();
        assert_eq!(names_of(&scan), names(&["a.md"]));
        scan.unreadable.sort_unstable();
        let expected = ["caf\u{FFFD}.md", "\u{FFFD}t\u{FFFD}/b.md"];
        assert_eq!(
            scan.unreadable,
            expected.map(Into::<std::path::PathBuf>::into)
        );
    }

    #[cfg(unix)]
    #[test]
    fn drives_unmounted_during_a_scan_are_noticed() {
        use std::cell::Cell;

        // What an unmounted drive leaves behind.
        let directory = directory_with(&[]);
        let drive = directory.path().canonicalize().unwrap();
        let mount_point = drive.to_str().unwrap();
        // The drive goes missing right after the first time it's checked. When it
        // was last seen there, that's before its mount point is looked up, and
        // otherwise after.
        for last_seen in [mount_point, "/"] {
            let is_mounted = Cell::new(true);
            let is_mount_point =
                |path: &Path| path == Path::new("/") || (path == drive && is_mounted.take());
            assert_eq!(
                scan_with(&drive, Some(last_seen), is_mount_point),
                Err(ScanError::NotMounted(mount_point.to_owned()))
            );
        }
    }
}
