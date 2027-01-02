use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
};

use jiff::Timestamp;

use super::chunks::Chunk;

/// The kinds of files that count as documents. Scans find all of them, and
/// [`Formats`] says which of them are registered when they're new.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// Read as it is, as UTF-8.
    Text,
    Pdf,
    Xlsx,
    Docx,
}

impl Format {
    /// The extensions of its files, in lowercase. Directories with files of a
    /// type added here become idle the next time they're scanned.
    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Text => &["txt", "md", "json"],
            Self::Pdf => &["pdf"],
            Self::Xlsx => &["xlsx"],
            Self::Docx => &["docx"],
        }
    }

    /// The format of the file at `path`, going by its name.
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?;
        [Self::Text, Self::Pdf, Self::Xlsx, Self::Docx]
            .into_iter()
            .find(|format| {
                format
                    .extensions()
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
    }
}

/// Which formats are registered when documents of them are found. Changing this
/// only affects documents found from then on: registered ones are kept, and only
/// removed once their files are gone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Formats {
    pub pdf: bool,
    pub xlsx: bool,
    pub docx: bool,
}

impl Formats {
    /// Whether new documents of `format` are registered. Text always is.
    pub fn allows(self, format: Format) -> bool {
        match format {
            Format::Text => true,
            Format::Pdf => self.pdf,
            Format::Xlsx => self.xlsx,
            Format::Docx => self.docx,
        }
    }

    /// The same, but with `format` allowed or not. Text can't be left out.
    pub fn with(mut self, format: Format, allowed: bool) -> Self {
        match format {
            Format::Text => {}
            Format::Pdf => self.pdf = allowed,
            Format::Xlsx => self.xlsx = allowed,
            Format::Docx => self.docx = allowed,
        }
        self
    }
}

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
    /// What its file was like when the chunks were made, or when it was last
    /// found unchanged. It isn't known for documents registered before this was
    /// kept.
    pub file: Option<FileState>,
    pub chunks: Vec<Chunk>,
}

/// What a document has in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    pub text: String,
    /// Differs from that of any other contents.
    pub hash: Vec<u8>,
    /// What its file was like when it was read.
    pub file: FileState,
}

/// What can be told about a file without reading it. If either of them differs
/// from before, the file may have changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    /// In bytes.
    pub size: u64,
    /// When it was last written, as far as its file system tells.
    pub modified: Timestamp,
}

/// What was seen of a document's file at one point.
#[derive(Clone, Debug, PartialEq)]
pub struct FileState {
    pub stamp: FileStamp,
    /// The SHA-256 hash of its bytes, which tells for certain whether it changed.
    pub hash: Vec<u8>,
    /// When it was seen, taken before the file was looked at.
    pub seen_at: Timestamp,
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
    ///
    /// Documents of formats that `formats` leaves out aren't new. They're neither
    /// new nor deleted while their files are there, so that leaving out a format
    /// doesn't remove what was registered before. Names of no known format are
    /// left to the scan, which found them as documents.
    pub fn changes(&self, registered: &HashSet<String>, formats: Formats) -> Changes {
        let is_readable = |name: &String| {
            let name = Path::new(name);
            !self.unreadable.iter().any(|path| name.starts_with(path))
        };
        let is_allowed = |name: &&String| {
            Format::of(Path::new(name)).is_none_or(|format| formats.allows(format))
        };
        let new = self
            .names
            .difference(registered)
            .filter(is_allowed)
            .cloned();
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

/// Whether the file at `path` counts as a document, going by its name, whatever
/// the [`Formats`] allowed.
pub fn is_document(path: &Path) -> bool {
    Format::of(path).is_some()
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
        let changes = scan.changes(&names(&["kept", "z", "y"]), Formats::default());
        assert_eq!(changes.new, ["a", "b"]);
        assert_eq!(changes.deleted, ["y", "z"]);
        assert_eq!(
            scan.changes(&scan.names, Formats::default()),
            Changes::default()
        );
    }

    #[test]
    fn documents_in_unreadable_folders_are_not_deleted() {
        let mut scan = Scan {
            unreadable: vec!["locked".into()],
            ..Scan::default()
        };
        let registered = names(&["locked/a.md", "locked2/a.md", "b.md"]);
        let deleted = scan.changes(&registered, Formats::default()).deleted;
        assert_eq!(deleted, ["b.md", "locked2/a.md"]);

        scan.unreadable = vec![PathBuf::new()];
        assert_eq!(
            scan.changes(&registered, Formats::default()),
            Changes::default()
        );
    }

    #[test]
    fn formats_are_recognized_by_extension_in_any_case() {
        assert_eq!(Format::of(Path::new("a/b.MD")), Some(Format::Text));
        assert_eq!(Format::of(Path::new("b.Pdf")), Some(Format::Pdf));
        assert_eq!(Format::of(Path::new("b.xlsx")), Some(Format::Xlsx));
        assert_eq!(Format::of(Path::new("b.DOCX")), Some(Format::Docx));
        assert_eq!(Format::of(Path::new("b.doc")), None);
        assert_eq!(Format::of(Path::new("pdf")), None);
        assert!(is_document(Path::new("b.pdf")));
    }

    #[test]
    fn only_documents_of_allowed_formats_are_new() {
        let scan = Scan {
            names: names(&["a.md", "b.pdf", "c.xlsx", "d.docx"]),
            ..Scan::default()
        };
        let none = HashSet::new();
        assert_eq!(scan.changes(&none, Formats::default()).new, ["a.md"]);
        let pdf = Formats::default().with(Format::Pdf, true);
        assert_eq!(scan.changes(&none, pdf).new, ["a.md", "b.pdf"]);
        let all = [Format::Pdf, Format::Xlsx, Format::Docx]
            .into_iter()
            .fold(Formats::default(), |formats, format| {
                formats.with(format, true)
            });
        assert_eq!(scan.changes(&none, all).new.len(), 4);
    }

    #[test]
    fn registered_documents_of_formats_left_out_are_kept_until_gone() {
        let scan = Scan {
            names: names(&["kept.pdf", "a.md"]),
            ..Scan::default()
        };
        let registered = names(&["kept.pdf", "gone.pdf", "a.md"]);
        let changes = scan.changes(&registered, Formats::default());
        assert_eq!(changes.new, Vec::<String>::new());
        assert_eq!(changes.deleted, ["gone.pdf"]);
    }

    #[test]
    fn text_is_always_allowed() {
        let formats = Formats::default().with(Format::Text, false);
        assert!(formats.allows(Format::Text));
        assert!(!formats.allows(Format::Pdf));
        assert!(formats.with(Format::Pdf, true).allows(Format::Pdf));
    }
}
