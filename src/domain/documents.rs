use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
};

use jiff::{SignedDuration, Timestamp};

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

/// How long after a file was seen a write may have left its [`FileStamp`] as it
/// was. Some file systems, such as FAT, keep times only to 2 seconds.
pub const RACY_WINDOW: SignedDuration = SignedDuration::from_secs(2);

/// The documents found in a directory and its subfolders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    /// Paths of the documents, relative to the directory, with what their files
    /// are like.
    pub names: HashMap<String, FileStamp>,
    /// Files and folders that couldn't be read, relative to the directory and
    /// spelled as in `names`. There may be documents in the folders.
    pub unreadable: Vec<PathBuf>,
    /// Where the drive with the directory is mounted, if that's known.
    pub mount_point: Option<String>,
    /// When it started, before any file was looked at.
    pub started_at: Timestamp,
    /// The hashes of the bytes of the files that [`Self::to_hash`] asks for, as
    /// far as they could be read.
    pub hashes: HashMap<String, Vec<u8>>,
    /// The hashes of the [`Contents`] of those files for which
    /// [`Hashing::Contents`] was asked.
    pub content_hashes: HashMap<String, Vec<u8>>,
}

/// What has to be hashed of a file to tell whether it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hashing {
    /// Its bytes, into [`Scan::hashes`].
    File,
    /// Its contents too, into [`Scan::content_hashes`], as the hash of the
    /// file that the chunks were made from isn't known.
    Contents,
}

/// What is kept of a registered document to tell whether its file changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registered {
    /// The hash of the [`Contents`] that the chunks were made from.
    pub hash: Vec<u8>,
    /// What its file was like when it was last seen, if that's known.
    pub file: Option<FileState>,
    /// What its file was like when a scan last found it modified, if one did.
    /// This isn't saved, as it only spares scans from hashing it again, or
    /// reading it again if it has no [`Self::file`], while it stays like that.
    pub found_modified: Option<FileState>,
}

impl Registered {
    /// The hash of the bytes of the file called `name` when it was last seen, if
    /// that's known. That of text files is also the hash of their contents.
    fn file_hash(&self, name: &str) -> Option<&[u8]> {
        match &self.file {
            Some(file) => Some(&file.hash),
            None => (Format::of(Path::new(name)) == Some(Format::Text)).then_some(&self.hash),
        }
    }

    /// Whether the file may have changed since it was last seen, if it's like
    /// `stamp` now.
    fn may_differ(&self, stamp: FileStamp) -> bool {
        self.file.as_ref().is_none_or(|file| file.may_differ(stamp))
    }

    /// What the file was like when a scan found it modified, if it may have
    /// changed since it was last seen but not since that scan, as it's like
    /// `stamp` now.
    fn still_modified(&self, stamp: FileStamp) -> Option<&FileState> {
        let found = self.found_modified.as_ref()?;
        (self.may_differ(stamp) && !found.may_differ(stamp)).then_some(found)
    }
}

impl FileState {
    /// Whether the file may have changed since it was seen, if it's like `stamp`
    /// now. A write soon before it was seen may have left its stamp.
    fn may_differ(&self, stamp: FileStamp) -> bool {
        let racy_since = self.seen_at.saturating_sub(RACY_WINDOW);
        self.stamp != stamp || racy_since.is_ok_and(|since| stamp.modified >= since)
    }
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
    /// Registered documents whose files changed, with what they're like now.
    pub modified: Vec<(String, FileState)>,
    /// Registered documents whose files were moved or renamed as they were.
    pub renamed: Vec<Renamed>,
    /// Registered documents whose files didn't change, though they may have
    /// looked so, with what they're like now.
    pub confirmed: Vec<(String, FileState)>,
}

/// A registered document whose file was moved or renamed without changing it.
#[derive(Clone, Debug, PartialEq)]
pub struct Renamed {
    pub from: String,
    pub to: String,
    /// What the file is like now.
    pub file: FileState,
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
    /// Which files have to be hashed to compare them with the `registered`
    /// documents, in the order of their names: those that may have changed, and
    /// new ones that may be registered ones moved or renamed, as they're as long
    /// as one of those that are gone.
    pub fn to_hash(
        &self,
        registered: &HashMap<String, Registered>,
        formats: Formats,
    ) -> Vec<(String, Hashing)> {
        // Files of the same format and size as one that is gone may be it.
        let gone: HashSet<_> = self
            .deleted(registered)
            .into_iter()
            .filter_map(|name| {
                let file = registered[&name].file.as_ref()?;
                Some((Format::of(Path::new(&name)), file.stamp.size))
            })
            .collect();
        let mut to_hash = Vec::new();
        for (name, stamp) in &self.names {
            if !is_allowed(name, formats) {
                continue;
            }
            let hashing = match registered.get(name) {
                // It was found modified already, and hasn't changed since.
                Some(document) if document.still_modified(*stamp).is_some() => continue,
                Some(document) if document.may_differ(*stamp) => match document.file_hash(name) {
                    Some(_) => Hashing::File,
                    None => Hashing::Contents,
                },
                Some(_) => continue,
                None if gone.contains(&(Format::of(Path::new(name)), stamp.size)) => Hashing::File,
                None => continue,
            };
            to_hash.push((name.clone(), hashing));
        }
        to_hash.sort_unstable_by(|(first, _), (second, _)| first.cmp(second));
        to_hash
    }

    /// Compares the documents found with the `registered` ones, in the order of
    /// their names. Those in folders that couldn't be read aren't deleted.
    ///
    /// Documents of formats that `formats` leaves out aren't new. They're neither
    /// new nor deleted while their files are there, so that leaving out a format
    /// doesn't remove what was registered before, nor are they checked for
    /// changes. Names of no known format are left to the scan, which found them as
    /// documents.
    ///
    /// Whether registered documents changed or were renamed is only known for
    /// the files whose hashes [`Self::to_hash`] asked for, and for those found
    /// modified before that haven't changed since. Those whose hashes are
    /// missing, as they couldn't be read, are left as they are.
    pub fn changes(&self, registered: &HashMap<String, Registered>, formats: Formats) -> Changes {
        let mut new: Vec<_> = self
            .names
            .keys()
            .filter(|name| !registered.contains_key(*name) && is_allowed(name, formats))
            .cloned()
            .collect();
        new.sort_unstable();
        let mut deleted = self.deleted(registered);
        let renamed = self.renames(registered, &mut deleted, &mut new);
        let mut changes = Changes {
            new,
            deleted,
            renamed,
            ..Changes::default()
        };
        self.check(registered, formats, &mut changes);
        changes
    }

    /// Takes the registered documents whose files were moved or renamed out of
    /// those `deleted`, and their new names out of those `new`. Each file that
    /// is gone is paired with the first new one that has the same bytes.
    fn renames(
        &self,
        registered: &HashMap<String, Registered>,
        deleted: &mut Vec<String>,
        new: &mut Vec<String>,
    ) -> Vec<Renamed> {
        let mut by_hash: HashMap<&[u8], Vec<&String>> = HashMap::new();
        for name in new.iter() {
            if let Some(hash) = self.hashes.get(name) {
                by_hash.entry(hash).or_default().push(name);
            }
        }
        let mut renamed = Vec::new();
        deleted.retain(|from| {
            let document = &registered[from];
            let Some(file) = &document.file else {
                return true;
            };
            let Some(same) = by_hash.get_mut(file.hash.as_slice()) else {
                return true;
            };
            let is_like = |to: &&String| is_rename(from, document, to, self.names[*to]);
            let Some(index) = same.iter().position(is_like) else {
                return true;
            };
            let to = same.remove(index).clone();
            let file = self.seen(&to, file.hash.clone());
            let from = from.clone();
            renamed.push(Renamed { from, to, file });
            false
        });
        let moved: HashSet<_> = renamed.iter().map(|renamed| &renamed.to).collect();
        new.retain(|name| !moved.contains(name));
        renamed
    }

    /// Adds to the `changes` the registered documents found whose files changed,
    /// and those whose files didn't though they may have looked so, in the
    /// order of their names, with what their files are like now.
    fn check(
        &self,
        registered: &HashMap<String, Registered>,
        formats: Formats,
        changes: &mut Changes,
    ) {
        let Changes {
            modified,
            confirmed,
            ..
        } = changes;
        let mut found: Vec<_> = self.names.iter().collect();
        found.sort_unstable_by_key(|(name, _)| *name);
        for (name, stamp) in found {
            let Some(document) = registered.get(name) else {
                continue;
            };
            if !is_allowed(name, formats) {
                continue;
            }
            if let Some(file) = document.still_modified(*stamp) {
                modified.push((name.clone(), file.clone()));
                continue;
            }
            let Some(hash) = self.hashes.get(name) else {
                continue;
            };
            let same = match document.file_hash(name) {
                Some(file_hash) => file_hash == hash.as_slice(),
                None => match self.content_hashes.get(name) {
                    Some(content_hash) => *content_hash == document.hash,
                    None => continue,
                },
            };
            let changed = if same {
                &mut *confirmed
            } else {
                &mut *modified
            };
            changed.push((name.clone(), self.seen(name, hash.clone())));
        }
    }

    /// The registered documents that aren't on disk, in the order of their
    /// names, leaving out those that may be in what couldn't be read.
    fn deleted(&self, registered: &HashMap<String, Registered>) -> Vec<String> {
        let is_readable = |name: &String| {
            let name = Path::new(name);
            !self.unreadable.iter().any(|path| name.starts_with(path))
        };
        let mut deleted: Vec<_> = registered
            .keys()
            .filter(|name| !self.names.contains_key(*name) && is_readable(name))
            .cloned()
            .collect();
        deleted.sort_unstable();
        deleted
    }

    /// What the file called `name` is like, as far as this scan saw it.
    fn seen(&self, name: &str, hash: Vec<u8>) -> FileState {
        FileState {
            stamp: self.names[name],
            hash,
            seen_at: self.started_at,
        }
    }
}

/// Whether new documents of the format of `name` are registered.
fn is_allowed(name: &str, formats: Formats) -> bool {
    Format::of(Path::new(name)).is_none_or(|format| formats.allows(format))
}

/// Whether the registered document called `from`, whose file is gone, may have
/// been moved to the file called `to`, which is like `stamp`. Only its hash can
/// tell for certain. Chunks are positions in the text, which differs between
/// formats, so it must be of the same one.
fn is_rename(from: &str, registered: &Registered, to: &str, stamp: FileStamp) -> bool {
    let same_format = Format::of(Path::new(from)) == Format::of(Path::new(to));
    let same_size = registered
        .file
        .as_ref()
        .is_some_and(|file| file.stamp.size == stamp.size);
    same_format && same_size
}

/// Whether the file at `path` counts as a document, going by its name, whatever
/// the [`Formats`] allowed.
pub fn is_document(path: &Path) -> bool {
    Format::of(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When the files in these tests were last written.
    fn written() -> Timestamp {
        "2026-12-31T10:00:00Z".parse().unwrap()
    }

    /// When they were registered, well after they were written.
    fn registered_at() -> Timestamp {
        "2026-12-31T12:00:00Z".parse().unwrap()
    }

    fn stamp(size: u64) -> FileStamp {
        FileStamp {
            size,
            modified: written(),
        }
    }

    /// Files whose sizes are the lengths of their names.
    fn names(names: &[&'static str]) -> HashMap<String, FileStamp> {
        let stamp = |name: &str| stamp(name.len() as u64);
        names
            .iter()
            .map(|name| ((*name).into(), stamp(name)))
            .collect()
    }

    /// Their hashes are their names, and their files are as in [`names`].
    fn registered(names: &[&'static str]) -> HashMap<String, Registered> {
        let registered = |name: &str| Registered {
            hash: name.into(),
            file: Some(FileState {
                stamp: stamp(name.len() as u64),
                hash: name.into(),
                seen_at: registered_at(),
            }),
            found_modified: None,
        };
        names
            .iter()
            .map(|name| ((*name).into(), registered(name)))
            .collect()
    }

    fn all_formats() -> Formats {
        [Format::Pdf, Format::Xlsx, Format::Docx]
            .into_iter()
            .fold(Formats::default(), |formats, format| {
                formats.with(format, true)
            })
    }

    fn names_of(files: &[(String, FileState)]) -> Vec<&str> {
        files.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test]
    fn changes_are_what_differs_in_order() {
        let scan = Scan {
            names: names(&["b", "a", "kept"]),
            ..Scan::default()
        };
        let changes = scan.changes(&registered(&["kept", "z", "y"]), Formats::default());
        assert_eq!(changes.new, ["a", "b"]);
        assert_eq!(changes.deleted, ["y", "z"]);
        let all = registered(&["b", "a", "kept"]);
        assert_eq!(scan.changes(&all, Formats::default()), Changes::default());
        assert_eq!(scan.to_hash(&all, Formats::default()), []);
    }

    #[test]
    fn documents_in_unreadable_folders_are_not_deleted() {
        let mut scan = Scan {
            unreadable: vec!["locked".into()],
            ..Scan::default()
        };
        let registered = registered(&["locked/a.md", "locked2/a.md", "b.md"]);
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
        let none = HashMap::new();
        assert_eq!(scan.changes(&none, Formats::default()).new, ["a.md"]);
        let pdf = Formats::default().with(Format::Pdf, true);
        assert_eq!(scan.changes(&none, pdf).new, ["a.md", "b.pdf"]);
        assert_eq!(scan.changes(&none, all_formats()).new.len(), 4);
    }

    #[test]
    fn registered_documents_of_formats_left_out_are_kept_until_gone() {
        let mut scan = Scan {
            names: names(&["kept.pdf", "a.md"]),
            ..Scan::default()
        };
        let registered = registered(&["kept.pdf", "gone.pdf", "a.md"]);
        let changes = scan.changes(&registered, Formats::default());
        assert_eq!(changes.new, Vec::<String>::new());
        assert_eq!(changes.deleted, ["gone.pdf"]);

        // Nor are they checked for changes.
        scan.names.get_mut("kept.pdf").unwrap().size += 1;
        assert_eq!(scan.to_hash(&registered, Formats::default()), []);
        let pdf = Formats::default().with(Format::Pdf, true);
        let to_hash = scan.to_hash(&registered, pdf);
        assert_eq!(to_hash, [("kept.pdf".into(), Hashing::File)]);
    }

    #[test]
    fn text_is_always_allowed() {
        let formats = Formats::default().with(Format::Text, false);
        assert!(formats.allows(Format::Text));
        assert!(!formats.allows(Format::Pdf));
        assert!(formats.with(Format::Pdf, true).allows(Format::Pdf));
    }

    #[test]
    fn files_whose_stamps_differ_are_hashed_to_tell_whether_they_changed() {
        let registered = registered(&["same.md", "longer.md", "touched.md", "back.md"]);
        let mut scan = Scan {
            names: names(&["same.md", "longer.md", "touched.md", "back.md"]),
            started_at: registered_at(),
            ..Scan::default()
        };
        scan.names.get_mut("longer.md").unwrap().size += 1;
        let later = written()
            .saturating_add(SignedDuration::from_mins(1))
            .unwrap();
        scan.names.get_mut("touched.md").unwrap().modified = later;
        // Restoring a backup can make a file older.
        let earlier = written()
            .saturating_sub(SignedDuration::from_mins(1))
            .unwrap();
        scan.names.get_mut("back.md").unwrap().modified = earlier;
        let to_hash = scan.to_hash(&registered, Formats::default());
        let expected =
            ["back.md", "longer.md", "touched.md"].map(|name| (name.into(), Hashing::File));
        assert_eq!(to_hash, expected);

        // Nothing is known until they're hashed.
        assert_eq!(
            scan.changes(&registered, Formats::default()),
            Changes::default()
        );

        scan.hashes = [
            ("longer.md".into(), b"other".to_vec()),
            ("touched.md".into(), b"touched.md".to_vec()),
            ("back.md".into(), b"older".to_vec()),
        ]
        .into();
        let changes = scan.changes(&registered, Formats::default());
        assert_eq!(names_of(&changes.modified), ["back.md", "longer.md"]);
        assert_eq!(names_of(&changes.confirmed), ["touched.md"]);
        // They're kept as they are now.
        let (_, touched) = &changes.confirmed[0];
        assert_eq!(touched.stamp.modified, later);
        assert_eq!(touched.seen_at, registered_at());
        let (_, longer) = &changes.modified[1];
        assert_eq!(longer.hash, b"other");
        assert_eq!(longer.stamp.size, "longer.md".len() as u64 + 1);
        assert!(changes.new.is_empty() && changes.deleted.is_empty());
    }

    #[test]
    fn files_written_soon_before_they_were_seen_are_hashed_anyway() {
        let mut registered = registered(&["racy.md", "calm.md"]);
        let racy = registered
            .get_mut("racy.md")
            .unwrap()
            .file
            .as_mut()
            .unwrap();
        racy.seen_at = written().saturating_add(RACY_WINDOW / 2).unwrap();
        let scan = Scan {
            names: names(&["racy.md", "calm.md"]),
            ..Scan::default()
        };
        let to_hash = scan.to_hash(&registered, Formats::default());
        assert_eq!(to_hash, [("racy.md".into(), Hashing::File)]);
    }

    #[test]
    fn files_of_documents_registered_before_they_were_kept_are_checked() {
        let mut registered = registered(&["a.md", "b.md", "c.pdf", "d.pdf"]);
        for document in registered.values_mut() {
            document.file = None;
        }
        let mut scan = Scan {
            names: names(&["a.md", "b.md", "c.pdf", "d.pdf"]),
            ..Scan::default()
        };
        let to_hash = scan.to_hash(&registered, all_formats());
        assert_eq!(
            to_hash,
            [
                ("a.md".into(), Hashing::File),
                ("b.md".into(), Hashing::File),
                ("c.pdf".into(), Hashing::Contents),
                ("d.pdf".into(), Hashing::Contents),
            ]
        );

        // The hash of a text file is that of its bytes. That of other files is
        // of their text, which only reading them tells.
        scan.hashes = [
            ("a.md".into(), b"a.md".to_vec()),
            ("b.md".into(), b"changed".to_vec()),
            ("c.pdf".into(), b"bytes of c".to_vec()),
            ("d.pdf".into(), b"bytes of d".to_vec()),
        ]
        .into();
        scan.content_hashes = [
            ("c.pdf".into(), b"c.pdf".to_vec()),
            ("d.pdf".into(), b"changed".to_vec()),
        ]
        .into();
        let changes = scan.changes(&registered, all_formats());
        assert_eq!(names_of(&changes.confirmed), ["a.md", "c.pdf"]);
        assert_eq!(names_of(&changes.modified), ["b.md", "d.pdf"]);
        // From then on, the hash of their bytes is known.
        assert_eq!(changes.confirmed[1].1.hash, b"bytes of c");
    }

    #[test]
    fn files_found_modified_are_not_read_again_until_they_change() {
        let mut registered = registered(&["a.pdf", "b.md", "c.pdf"]);
        let scan = Scan {
            names: names(&["a.pdf", "b.md", "c.pdf"]),
            started_at: registered_at(),
            ..Scan::default()
        };
        let found_modified = |name: &str, stamp: FileStamp| FileState {
            stamp,
            hash: format!("changed {name}").into(),
            seen_at: registered_at(),
        };
        for (name, document) in &mut registered {
            document.file = None;
            document.found_modified = Some(found_modified(name, scan.names[name]));
        }
        // That of c.pdf was written again after it was found modified.
        let c = &mut registered.get_mut("c.pdf").unwrap().found_modified;
        c.as_mut().unwrap().stamp.size += 1;

        let to_hash = scan.to_hash(&registered, all_formats());
        assert_eq!(to_hash, [("c.pdf".into(), Hashing::Contents)]);
        let changes = scan.changes(&registered, all_formats());
        assert_eq!(names_of(&changes.modified), ["a.pdf", "b.md"]);
        assert_eq!(changes.modified[0].1.hash, b"changed a.pdf");

        // Once another instance has processed it, its file is checked as before.
        let a = registered.get_mut("a.pdf").unwrap();
        a.file = Some(found_modified("a.pdf", scan.names["a.pdf"]));
        assert_eq!(
            scan.to_hash(&registered, all_formats()),
            [("c.pdf".into(), Hashing::Contents)]
        );
        let changes = scan.changes(&registered, all_formats());
        assert_eq!(names_of(&changes.modified), ["b.md"]);
    }

    #[test]
    fn files_that_could_not_be_hashed_are_left_as_they_are() {
        let registered = registered(&["a.md"]);
        let mut scan = Scan {
            names: names(&["a.md"]),
            unreadable: vec!["a.md".into()],
            ..Scan::default()
        };
        scan.names.get_mut("a.md").unwrap().size = 0;
        assert_eq!(
            scan.changes(&registered, Formats::default()),
            Changes::default()
        );
    }

    #[test]
    fn registered_files_moved_as_they_were_are_renamed() {
        // Each one that is gone is as long as a new one, whose name is as long.
        let registered = registered(&["old/a.md", "old/b.md", "old/c.md", "old/d.pdf"]);
        let mut scan = Scan {
            names: names(&["new/a.md", "new/b.md", "new/c.md", "new/d.md", "another.md"]),
            started_at: registered_at(),
            ..Scan::default()
        };
        let to_hash = scan.to_hash(&registered, all_formats());
        // Only files of the same format and size may be the same.
        let expected = ["new/a.md", "new/b.md", "new/c.md", "new/d.md"];
        assert_eq!(to_hash, expected.map(|name| (name.into(), Hashing::File)));

        scan.hashes = [
            ("new/a.md".into(), b"old/a.md".to_vec()),
            ("new/b.md".into(), b"edited".to_vec()),
            // Copies of one file go to the first one that is gone.
            ("new/c.md".into(), b"old/c.md".to_vec()),
            ("new/d.md".into(), b"old/c.md".to_vec()),
        ]
        .into();
        let changes = scan.changes(&registered, all_formats());
        let renamed: Vec<_> = changes
            .renamed
            .iter()
            .map(|renamed| (renamed.from.as_str(), renamed.to.as_str()))
            .collect();
        assert_eq!(
            renamed,
            [("old/a.md", "new/a.md"), ("old/c.md", "new/c.md")]
        );
        assert_eq!(changes.renamed[0].file.seen_at, registered_at());
        assert_eq!(changes.deleted, ["old/b.md", "old/d.pdf"]);
        assert_eq!(changes.new, ["another.md", "new/b.md", "new/d.md"]);
    }
}
