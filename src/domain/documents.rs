use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
};

use super::chunks::Chunk;

/// Which files count as documents, in lowercase. Directories with files of a
/// type added here become idle the next time they're scanned.
const EXTENSIONS: [&str; 3] = ["txt", "md", "json"];

/// The documents found in a directory and its subfolders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    /// Paths of the documents, relative to the directory.
    pub names: HashSet<String>,
    /// Files and folders that couldn't be read, relative to the directory and
    /// spelled as in `names`. There may be documents in the folders.
    pub unreadable: Vec<PathBuf>,
    /// Where the drive with the directory is mounted, if that's known.
    pub mount_point: Option<String>,
}

/// What is kept of a document. That doesn't include its text, only where the
/// chunks are in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    /// Its path, relative to the directory.
    pub name: String,
    /// The hash of the [`Contents`] that the chunks were made from.
    pub hash: Vec<u8>,
    pub chunks: Vec<Chunk>,
}

/// What a document has in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    pub text: String,
    /// Differs from that of any other contents.
    pub hash: Vec<u8>,
}

/// How the documents on disk differ from the registered ones.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub new: Vec<String>,
    pub deleted: Vec<String>,
}

/// Why a directory can't be scanned. This says nothing about its documents.
#[derive(Clone, Debug, PartialEq)]
pub enum ScanError {
    /// Nothing is mounted at this path, where the directory's drive used to be.
    NotMounted(String),
    NotFound,
    Unreadable(String),
}

/// Why the text of a document can't be read.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadError {
    /// The whole directory can't be read, so it's of no use to try others in it.
    Directory(ScanError),
    /// Only this document can't be read. This is a message for the user.
    Document(String),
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

impl Scan {
    /// Compares the documents found with the `registered` ones, in the order of
    /// their names. Those in folders that couldn't be read aren't deleted.
    pub fn changes(&self, registered: &HashSet<String>) -> Changes {
        let is_readable = |name: &String| {
            let name = Path::new(name);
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

/// Whether the file at `path` counts as a document, going by its name.
pub fn is_document(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&'static str]) -> HashSet<String> {
        names.iter().map(|name| (*name).into()).collect()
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
}
