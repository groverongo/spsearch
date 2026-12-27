//! Finds the documents in a directory on disk. It knows nothing about which of
//! them are registered, or where that is kept.

use std::{
    collections::HashSet,
    fmt, fs, io,
    path::{Path, PathBuf},
};

use gpui::SharedString;
use walkdir::{DirEntry, WalkDir};

/// Which files count as documents, in lowercase. Directories with files of a
/// type added here become idle the next time they're scanned.
const EXTENSIONS: [&str; 3] = ["txt", "md", "json"];

/// The documents found in a directory and its subfolders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    /// Paths of the documents, relative to the directory.
    pub names: HashSet<SharedString>,
    /// What couldn't be read, relative to the directory. There may be documents
    /// in it.
    pub unreadable: Vec<PathBuf>,
    /// Where the drive with the directory is mounted, if that's known.
    pub mount_point: Option<SharedString>,
}

/// How the documents on disk differ from the registered ones.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub new: Vec<SharedString>,
    pub deleted: Vec<SharedString>,
}

/// Why a directory can't be scanned. This says nothing about its documents.
#[derive(Clone, Debug, PartialEq)]
pub enum ScanError {
    /// Nothing is mounted at this path, where the directory's drive used to be.
    NotMounted(SharedString),
    NotFound,
    Unreadable(SharedString),
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMounted(mount_point) => {
                write!(formatter, "No drive is mounted at {mount_point}")
            }
            Self::NotFound => write!(formatter, "Folder not found"),
            Self::Unreadable(error) => write!(formatter, "Couldn't read the folder: {error}"),
        }
    }
}

impl From<io::Error> for ScanError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            _ => Self::Unreadable(error.to_string().into()),
        }
    }
}

impl Scan {
    /// Compares the documents found with the `registered` ones, in the order of
    /// their names. Those in folders that couldn't be read aren't deleted.
    pub fn changes(&self, registered: &HashSet<SharedString>) -> Changes {
        let is_readable = |name: &SharedString| {
            let name = Path::new(name.as_str());
            !self.unreadable.iter().any(|path| name.starts_with(path))
        };
        let new = self.names.difference(registered).cloned();
        let deleted = registered.difference(&self.names).cloned();
        let mut changes = Changes {
            new: new.collect(),
            deleted: deleted.filter(is_readable).collect(),
        };
        changes.new.sort_unstable();
        changes.deleted.sort_unstable();
        changes
    }
}

/// Checks that `directory` can be read, and that its drive is mounted if it was
/// last seen at `mount_point`.
///
/// An unmounted drive usually leaves an empty folder, which would otherwise look
/// as if all documents had been deleted.
pub fn check_directory(directory: &Path, mount_point: Option<&str>) -> Result<(), ScanError> {
    if let Some(mount_point) = mount_point
        && !is_mount_point(Path::new(mount_point))
    {
        return Err(ScanError::NotMounted(mount_point.to_owned().into()));
    }
    fs::read_dir(directory)?;
    Ok(())
}

/// Finds all documents in `directory`, apart from hidden files and folders and
/// symbolic links. `mount_point` is where its drive was last seen.
pub fn scan(directory: &Path, mount_point: Option<&str>) -> Result<Scan, ScanError> {
    check_directory(directory, mount_point)?;
    let mut scan = Scan {
        mount_point: find_mount_point(directory),
        ..Scan::default()
    };
    let relative = |path: &Path| path.strip_prefix(directory).unwrap_or(path).to_owned();
    let is_shown = |entry: &DirEntry| entry.depth() == 0 || !is_hidden(entry);
    for entry in WalkDir::new(directory).into_iter().filter_entry(is_shown) {
        match entry {
            Ok(entry) if entry.file_type().is_file() && is_document(entry.path()) => {
                let name = relative(entry.path()).to_string_lossy().into_owned();
                scan.names.insert(name.into());
            }
            Ok(_) => {}
            // An empty path stands for the whole directory.
            Err(error) => scan
                .unreadable
                .push(error.path().map(relative).unwrap_or_default()),
        }
    }
    // The drive may have been unmounted in the meantime.
    check_directory(directory, scan.mount_point.as_deref())?;
    Ok(scan)
}

fn is_hidden(entry: &DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

fn is_document(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The folder at which the drive with `path` is mounted. This is only known on
/// Unix; elsewhere, directories on a missing drive aren't found.
#[cfg(unix)]
fn find_mount_point(path: &Path) -> Option<SharedString> {
    // The mount point is above what links lead to rather than above the links.
    let path = path.canonicalize().ok()?;
    let mount_point = path.ancestors().find(|path| is_mount_point(path))?;
    Some(mount_point.to_string_lossy().into_owned().into())
}

#[cfg(not(unix))]
fn find_mount_point(_: &Path) -> Option<SharedString> {
    None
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
    use super::*;

    fn names(names: &[&'static str]) -> HashSet<SharedString> {
        names.iter().map(|name| (*name).into()).collect()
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
        assert_eq!(scan.names, expected);
        assert!(scan.unreadable.is_empty());
    }

    #[test]
    fn hidden_directories_can_be_scanned_themselves() {
        let directory = directory_with(&[".notes/a.md"]);
        let scan = scan(&directory.path().join(".notes"), None).unwrap();
        assert_eq!(scan.names, names(&["a.md"]));
    }

    #[test]
    fn changes_are_what_differs_in_order() {
        let scan = Scan {
            names: names(&["b", "a", "kept"]),
            ..Scan::default()
        };
        let changes = scan.changes(&names(&["kept", "z", "y"]));
        assert_eq!(changes.new, ["a", "b"]);
        assert_eq!(changes.deleted, ["y", "z"]);
        assert_eq!(scan.changes(&scan.names), Changes::default());
    }

    #[test]
    fn documents_in_unreadable_folders_are_not_deleted() {
        let mut scan = Scan {
            unreadable: vec!["locked".into()],
            ..Scan::default()
        };
        let registered = names(&["locked/a.md", "locked2/a.md", "b.md"]);
        let deleted = scan.changes(&registered).deleted;
        assert_eq!(deleted, ["b.md", "locked2/a.md"]);

        scan.unreadable = vec![PathBuf::new()];
        assert_eq!(scan.changes(&registered), Changes::default());
    }

    #[test]
    fn missing_folders_and_files_cannot_be_scanned() {
        let directory = directory_with(&["a.md"]);
        let missing = scan(&directory.path().join("missing"), None);
        assert_eq!(missing, Err(ScanError::NotFound));
        let file = scan(&directory.path().join("a.md"), None);
        assert!(matches!(file, Err(ScanError::Unreadable(_))), "{file:?}");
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
        assert_eq!(scan(&link, None).unwrap().names, names(&["a.md"]));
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
                Err(ScanError::NotMounted(mount_point.to_owned().into()))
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
        let found = find_mount_point(Path::new("/proc/sys/kernel"));
        assert_eq!(found, Some("/proc".into()));
    }
}
