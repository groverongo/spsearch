use std::{
    collections::{HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{Rgba, SharedString, rgb};

use super::item::MAX_TAGS;
use crate::{
    documents::{self, Scan, ScanError},
    store::{ItemRecord, Status, Store, Tag},
    theme,
};

/// All items, and all tags they can have.
///
/// Errors are messages for the user. Changes that fail aren't made, but failed
/// scans and processing leave a [`Check`], unlock the item and keep the documents
/// saved until then.
pub struct Catalog {
    items: Vec<Rc<ItemRecord>>,
    tags: Vec<Tag>,
    /// What the last scan of each item found, by path. Disabled items and those
    /// that haven't been scanned yet have none.
    checks: HashMap<SharedString, Check>,
    /// The items being processed, by path, which can't be changed meanwhile.
    /// Only the documents already registered are saved, so if the app closes,
    /// the items are idle again and the next scan finds what is left to do.
    processing: HashMap<SharedString, Processing>,
    store: Box<dyn Store>,
}

pub type Check = Result<Pending, CheckError>;

/// Why it isn't known how an item's documents differ from the registered ones.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckError {
    /// The directory couldn't be scanned.
    Scan(ScanError),
    /// The directory was scanned, but the store failed. This is a message for
    /// the user.
    Store(SharedString),
}

/// How much an item's documents on disk differ from the registered ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pending {
    /// Documents that aren't registered.
    pub new: usize,
    /// Registered documents that are no longer on disk.
    pub deleted: usize,
    /// Files and folders that couldn't be read, so they aren't in the others.
    pub unreadable: usize,
}

#[derive(Default)]
struct Processing {
    remaining: VecDeque<Change>,
    /// How many documents there were to register or remove at the start.
    total: usize,
}

enum Change {
    Add(SharedString),
    Remove(SharedString),
}

impl Catalog {
    pub fn load(mut store: impl Store + 'static) -> io::Result<Self> {
        let (items, tags) = store.load()?;
        Ok(Self {
            items: items.into_iter().map(Rc::new).collect(),
            tags,
            checks: HashMap::new(),
            processing: HashMap::new(),
            store: Box::new(store),
        })
    }

    pub fn items(&self) -> &[Rc<ItemRecord>] {
        &self.items
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    /// The color of the tag called `name`, or a neutral one if it's unknown.
    pub fn tag_color(&self, name: &SharedString) -> Rgba {
        self.tags
            .iter()
            .find(|tag| tag.name == *name)
            .map_or(rgb(theme::MUTED_TEXT), |tag| tag.color)
    }

    pub fn item(&self, path: &str) -> Option<&Rc<ItemRecord>> {
        self.items.iter().find(|item| item.path == path)
    }

    /// Adds an item before the others. Its path is saved in its simplest form.
    pub fn add_item(&mut self, mut item: ItemRecord) -> Result<(), SharedString> {
        self.check_new_item(&item)?;
        item.path = simplified(Path::new(item.path.as_str()));
        self.store
            .add_item(&item)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        self.items.insert(0, Rc::new(item));
        Ok(())
    }

    /// Checks whether `item` can be added, other than whether its directory
    /// exists.
    pub fn check_new_item(&self, item: &ItemRecord) -> Result<(), SharedString> {
        check_details(&item.title, &item.tags)?;
        if item.path.is_empty() {
            return Err("Enter a directory path".into());
        }
        let path = Path::new(item.path.as_str());
        if !path.is_absolute() {
            return Err("Enter the full path of the directory".into());
        }
        // Disabled items count too, so enabling one can't cause a duplicate.
        // Comparing them as paths also finds those saved before paths were
        // simplified.
        let same_path = |other: &&Rc<ItemRecord>| Path::new(other.path.as_str()) == path;
        if let Some(other) = self.items.iter().find(same_path) {
            return Err(match other.status {
                Status::Enabled | Status::Idle => "This directory has already been added",
                Status::Disabled => {
                    "This directory is disabled. Re-enable it instead of adding it again"
                }
            }
            .into());
        }
        Ok(())
    }

    pub fn is_processing(&self, path: &str) -> bool {
        self.processing.contains_key(path)
    }

    /// What the last scan of the item at `path` found, if there was one. What has
    /// been processed since is taken off.
    pub fn check(&self, path: &str) -> Option<&Check> {
        self.checks.get(path)
    }

    /// Whether scanning the item at `path` is of use now.
    pub fn can_be_scanned(&self, path: &str) -> bool {
        let is_disabled = |item: &Rc<ItemRecord>| item.status == Status::Disabled;
        !self.is_processing(path) && self.item(path).is_some_and(|item| !is_disabled(item))
    }

    /// Prepares a scan of the item at `path`, to run on another thread.
    pub fn scan_job(
        &self,
        path: &str,
    ) -> impl FnOnce() -> Result<Scan, ScanError> + Send + 'static {
        let mount_point = self.item(path).and_then(|item| item.mount_point.clone());
        let path = PathBuf::from(path);
        move || documents::scan(&path, mount_point.as_deref())
    }

    /// Keeps the result of scanning the item at `path`. It's idle if there are
    /// documents to register or remove, and enabled if there are none. If it
    /// couldn't be scanned, or the result couldn't be saved, its status stays.
    pub fn apply_scan(
        &mut self,
        path: &str,
        scan: Result<Scan, ScanError>,
    ) -> Result<(), SharedString> {
        // The item may have been disabled or processed since the scan started.
        if !self.can_be_scanned(path) {
            return Ok(());
        }
        let compared = self.compare(path, scan)?;
        let status = match compared {
            Ok(changes) if changes.remaining.is_empty() => Status::Enabled,
            Ok(_) => Status::Idle,
            Err(_) => return Ok(()),
        };
        if find_item(&mut self.items, path)?.status == status {
            return Ok(());
        }
        self.set_status(path, status)
            .map_err(|message| self.fail_check(path, message))
    }

    /// Keeps that the store failed while checking the item at `path`, so that its
    /// row doesn't look up to date. Without any check, it would be scanned again
    /// right away.
    fn fail_check(&mut self, path: &str, message: SharedString) -> SharedString {
        let error = CheckError::Store(message.clone());
        self.checks.insert(path.to_owned().into(), Err(error));
        message
    }

    /// Finds what has to be done for the item at `path` to match `scan`, and
    /// keeps how much it is.
    fn compare(
        &mut self,
        path: &str,
        scan: Result<Scan, ScanError>,
    ) -> Result<Result<Processing, ScanError>, SharedString> {
        let item = find_item(&mut self.items, path)?;
        let scan = match scan {
            Ok(scan) => scan,
            Err(error) => {
                let failed = CheckError::Scan(error.clone());
                self.checks.insert(item.path.clone(), Err(failed));
                return Ok(Err(error));
            }
        };
        let title = item.title.clone();
        let couldnt_check =
            |error: io::Error| format!("Couldn't check the documents of {title}: {error}").into();
        let registered = match self.store.documents(path) {
            Ok(registered) => registered,
            Err(error) => return Err(self.fail_check(path, couldnt_check(error))),
        };
        if item.mount_point != scan.mount_point {
            let mount_point = scan.mount_point.as_deref();
            if let Err(error) = self.store.set_mount_point(path, mount_point) {
                return Err(self.fail_check(path, couldnt_check(error)));
            }
            Rc::make_mut(item).mount_point = scan.mount_point.clone();
        }

        let changes = scan.changes(&registered);
        let pending = Pending {
            new: changes.new.len(),
            deleted: changes.deleted.len(),
            unreadable: scan.unreadable.len(),
        };
        self.checks.insert(item.path.clone(), Ok(pending));
        let new = changes.new.into_iter().map(Change::Add);
        let remaining: VecDeque<_> = new
            .chain(changes.deleted.into_iter().map(Change::Remove))
            .collect();
        let processing = Processing {
            total: remaining.len(),
            remaining,
        };
        // Another instance may have changed them.
        if item.document_count != registered.len() {
            Rc::make_mut(item).document_count = registered.len();
        }
        Ok(Ok(processing))
    }

    /// Locks the idle item at `path` until it's processed. Next, scan it and
    /// call [`Self::plan_processing`].
    pub fn start_processing(&mut self, path: &str) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        let item = find_item(&mut self.items, path)?;
        if item.status != Status::Idle {
            return Err("Only idle directories can be processed".into());
        }
        self.processing
            .insert(item.path.clone(), Processing::default());
        Ok(())
    }

    /// Prepares what [`Self::process_next`] does for the item at `path`. If it
    /// couldn't be scanned, it's unlocked and stays idle.
    pub fn plan_processing(
        &mut self,
        path: &str,
        scan: Result<Scan, ScanError>,
    ) -> Result<(), SharedString> {
        let planned = self.compare(path, scan).and_then(|compared| {
            let title = &find_item(&mut self.items, path)?.title;
            compared.map_err(|error| format!("Couldn't process {title}: {error}").into())
        });
        match planned {
            Ok(processing) => {
                self.processing.insert(path.to_owned().into(), processing);
                Ok(())
            }
            Err(error) => {
                self.processing.remove(path);
                Err(error)
            }
        }
    }

    /// Registers or removes one document of the item at `path`, and saves that.
    /// Returns whether there may be more to do; if not, the item is unlocked and
    /// enabled.
    ///
    /// After an error, the item is unlocked and stays idle. What was done until
    /// then is kept, so processing it again continues from there.
    pub fn process_next(&mut self, path: &str) -> Result<bool, SharedString> {
        let item = find_item(&mut self.items, path)?;
        let Some(processing) = self.processing.get_mut(path) else {
            return Err("This directory isn't being processed".into());
        };
        let Some(change) = processing.remaining.front() else {
            self.processing.remove(path);
            return self.set_status(path, Status::Enabled).map(|()| false);
        };

        let saved = match change {
            Change::Add(name) => self.store.add_document(path, name),
            Change::Remove(name) => self.store.remove_document(path, name),
        };
        if let Err(error) = saved {
            let total = processing.total;
            let done = total - processing.remaining.len();
            let message = format!(
                "Processing {} stopped after {done} of {total} documents: {error}. \
                 Process it again to continue",
                item.title
            );
            self.processing.remove(path);
            return Err(message.into());
        }
        let count = &mut Rc::make_mut(item).document_count;
        let mut unknown = Pending::default();
        let pending = match self.checks.get_mut(path) {
            Some(Ok(pending)) => pending,
            _ => &mut unknown,
        };
        let left = match change {
            Change::Add(_) => {
                *count += 1;
                &mut pending.new
            }
            Change::Remove(_) => {
                *count = count.saturating_sub(1);
                &mut pending.deleted
            }
        };
        *left = left.saturating_sub(1);
        processing.remaining.pop_front();
        Ok(true)
    }

    fn check_unlocked(&self, path: &str) -> Result<(), SharedString> {
        if self.is_processing(path) {
            return Err("This directory is being processed. Try again once it's done".into());
        }
        Ok(())
    }

    /// Replaces the title and tags of the item at `path`. The path itself can't
    /// be changed, as it identifies the item.
    pub fn edit_item(
        &mut self,
        path: &str,
        title: SharedString,
        tags: Vec<SharedString>,
    ) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        check_details(&title, &tags)?;
        let item = find_item(&mut self.items, path)?;
        // Saving this would make the item look recently updated.
        if item.title == title && item.tags == tags {
            return Ok(());
        }
        self.store
            .edit_item(path, &title, &tags)
            .map_err(|error| format!("Couldn't save the item: {error}"))?;
        let item = Rc::make_mut(item);
        item.title = title;
        item.tags = tags;
        Ok(())
    }

    /// Disables the item at `path`, which removes its documents, or enables it
    /// again if it's disabled.
    pub fn toggle_disabled(&mut self, path: &str) -> Result<(), SharedString> {
        self.check_unlocked(path)?;
        let status = find_item(&mut self.items, path)?.status.toggled();
        self.set_status(path, status)
    }

    fn set_status(&mut self, path: &str, status: Status) -> Result<(), SharedString> {
        let item = find_item(&mut self.items, path)?;
        self.store
            .set_status(path, status)
            .map_err(|error| format!("Couldn't change the status of {}: {error}", item.title))?;
        let item = Rc::make_mut(item);
        item.status = status;
        if status == Status::Disabled {
            item.document_count = 0;
            item.mount_point = None;
            self.checks.remove(path);
        }
        Ok(())
    }

    pub fn add_tag(&mut self, tag: Tag) -> Result<(), SharedString> {
        if tag.name.is_empty() {
            return Err("Enter a name".into());
        }
        let name = tag.name.to_lowercase();
        if self.tags.iter().any(|tag| tag.name.to_lowercase() == name) {
            return Err("There is already a tag with this name".into());
        }

        self.store
            .add_tag(&tag)
            .map_err(|error| format!("Couldn't save the tag: {error}"))?;
        self.tags.push(tag);
        Ok(())
    }
}

/// Checks what can be edited about an item.
fn check_details(title: &str, tags: &[SharedString]) -> Result<(), SharedString> {
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    if tags.len() > MAX_TAGS {
        return Err(format!("Choose up to {MAX_TAGS} tags").into());
    }
    Ok(())
}

/// Leaves out repeated and trailing separators and `.`, so that a directory is
/// always written the same way. Links and `..` stay, as resolving them would
/// need the directory to exist.
fn simplified(path: &Path) -> SharedString {
    let path: PathBuf = path.components().collect();
    path.to_string_lossy().into_owned().into()
}

fn find_item<'a>(
    items: &'a mut [Rc<ItemRecord>],
    path: &str,
) -> Result<&'a mut Rc<ItemRecord>, SharedString> {
    items
        .iter_mut()
        .find(|item| item.path == path)
        .ok_or("This directory is no longer in the list".into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::store::SqliteStore;

    fn item(title: &'static str, path: &'static str) -> ItemRecord {
        ItemRecord {
            title: title.into(),
            path: path.into(),
            tags: Vec::new(),
            created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            status: Status::Enabled,
            document_count: 0,
            mount_point: None,
        }
    }

    fn idle_item(title: &'static str, path: &'static str) -> ItemRecord {
        ItemRecord {
            status: Status::Idle,
            ..item(title, path)
        }
    }

    fn scan(names: &[&'static str]) -> Result<Scan, ScanError> {
        Ok(Scan {
            names: names.iter().map(|name| (*name).into()).collect(),
            ..Scan::default()
        })
    }

    fn process(
        catalog: &mut Catalog,
        path: &str,
        names: &[&'static str],
    ) -> Result<(), SharedString> {
        catalog.start_processing(path)?;
        catalog.plan_processing(path, scan(names))?;
        while catalog.process_next(path)? {}
        Ok(())
    }

    fn tag(name: &'static str) -> Tag {
        Tag {
            name: name.into(),
            description: "".into(),
            color: rgb(theme::TAG_COLORS[0]),
        }
    }

    /// Checks that the store has the same items and tags as the catalog.
    fn assert_saved(catalog: &mut Catalog) {
        let (items, tags) = catalog.store.load().unwrap();
        let items: Vec<_> = items.into_iter().map(Rc::new).collect();
        assert_eq!(catalog.items(), items);
        assert_eq!(catalog.tags(), tags);
    }

    #[test]
    fn changes_are_saved_as_shown() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("a")).unwrap();
        catalog.add_item(item("A", "/a/")).unwrap();
        assert_saved(&mut catalog);
        catalog
            .edit_item("/a", "New".into(), vec!["a".into()])
            .unwrap();
        assert_saved(&mut catalog);
        // From enabled to disabled, idle and enabled again.
        catalog.toggle_disabled("/a").unwrap();
        assert_saved(&mut catalog);
        catalog.toggle_disabled("/a").unwrap();
        assert_saved(&mut catalog);
        process(&mut catalog, "/a", &["1.md", "2.md"]).unwrap();
        assert_eq!(catalog.items()[0].document_count, 2);
        assert_saved(&mut catalog);
        catalog.toggle_disabled("/a").unwrap();
        assert_eq!(catalog.items()[0].document_count, 0);
        assert_saved(&mut catalog);
    }

    #[test]
    fn scans_decide_between_idle_and_enabled() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        let mut scanned = |names: &[&'static str]| {
            catalog.apply_scan("/a", scan(names)).unwrap();
            assert_saved(&mut catalog);
            let pending = catalog.check("/a").unwrap().clone().unwrap();
            let status = catalog.items()[0].status;
            if status == Status::Idle {
                process(&mut catalog, "/a", names).unwrap();
                assert_eq!(catalog.items()[0].status, Status::Enabled);
                assert_eq!(catalog.check("/a"), Some(&Ok(Pending::default())));
                assert_eq!(catalog.items()[0].document_count, names.len());
            }
            (status, pending.new, pending.deleted)
        };
        assert_eq!(scanned(&[]), (Status::Enabled, 0, 0));
        assert_eq!(scanned(&["1", "2"]), (Status::Idle, 2, 0));
        assert_eq!(scanned(&["1", "2"]), (Status::Enabled, 0, 0));
        assert_eq!(scanned(&["2", "3"]), (Status::Idle, 1, 1));
        assert_eq!(scanned(&[]), (Status::Idle, 0, 2));
    }

    #[test]
    fn interrupted_processing_continues_where_it_stopped() {
        const NAMES: [&str; 3] = ["1", "2", "3"];
        let directory = tempfile::tempdir().unwrap();
        let open = || Catalog::load(SqliteStore::open_at(directory.path())).unwrap();

        let mut catalog = open();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", scan(&NAMES)).unwrap();
        assert!(catalog.process_next("/a").unwrap());
        assert!(catalog.process_next("/a").unwrap());
        let left = |catalog: &Catalog| catalog.check("/a").unwrap().clone().unwrap().new;
        assert_eq!(left(&catalog), 1);
        // As if the app had quit.
        drop(catalog);

        let mut catalog = open();
        assert!(!catalog.is_processing("/a"));
        assert_eq!(catalog.items()[0].status, Status::Idle);
        assert_eq!(catalog.items()[0].document_count, 2);
        catalog.start_processing("/a").unwrap();
        catalog.plan_processing("/a", scan(&NAMES)).unwrap();
        assert_eq!(left(&catalog), 1);
        while catalog.process_next("/a").unwrap() {}
        assert_eq!(catalog.items()[0].document_count, 3);
        assert_eq!(catalog.items()[0].status, Status::Enabled);
        assert_saved(&mut catalog);
    }

    #[test]
    fn unmounted_drives_change_nothing_until_they_are_back() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        let mounted = |names| Scan {
            mount_point: Some("/mnt".into()),
            ..scan(names).unwrap()
        };
        let not_mounted = ScanError::NotMounted("/mnt".into());
        catalog.add_item(idle_item("A", "/mnt/a")).unwrap();
        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        process(&mut catalog, "/mnt/a", &["1"]).unwrap();
        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        assert_saved(&mut catalog);

        for status in [Status::Enabled, Status::Idle] {
            catalog.set_status("/mnt/a", status).unwrap();
            let before = catalog.items().to_vec();
            catalog
                .apply_scan("/mnt/a", Err(not_mounted.clone()))
                .unwrap();
            assert_eq!(catalog.items(), before);
            let failed = CheckError::Scan(not_mounted.clone());
            assert_eq!(catalog.check("/mnt/a"), Some(&Err(failed)));
        }

        // The drive can also go missing right before processing.
        catalog.start_processing("/mnt/a").unwrap();
        let error = catalog.plan_processing("/mnt/a", Err(not_mounted));
        assert!(error.unwrap_err().contains("No drive is mounted at /mnt"));
        assert!(!catalog.is_processing("/mnt/a"));
        assert_eq!(catalog.items()[0].document_count, 1);

        catalog.apply_scan("/mnt/a", Ok(mounted(&["1"]))).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Enabled);
        assert_saved(&mut catalog);
    }

    #[cfg(unix)]
    #[test]
    fn scans_know_where_the_drive_was_mounted() {
        // Nothing is mounted here, so it's what an unmounted drive leaves behind.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        let added = ItemRecord {
            path: path.to_owned().into(),
            ..idle_item("A", "")
        };
        catalog.add_item(added).unwrap();
        assert!(catalog.scan_job(path)().is_ok());

        let mounted = Scan {
            mount_point: Some(path.to_owned().into()),
            ..Scan::default()
        };
        catalog.apply_scan(path, Ok(mounted)).unwrap();
        let not_mounted = ScanError::NotMounted(path.to_owned().into());
        assert_eq!(catalog.scan_job(path)(), Err(not_mounted));
    }

    #[test]
    fn late_scans_are_ignored() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(idle_item("A", "/a")).unwrap();
        catalog.start_processing("/a").unwrap();
        catalog.apply_scan("/a", scan(&[])).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Idle);
        catalog.plan_processing("/a", scan(&[])).unwrap();
        assert!(!catalog.process_next("/a").unwrap());

        catalog.toggle_disabled("/a").unwrap();
        catalog.apply_scan("/a", scan(&["1"])).unwrap();
        assert_eq!(catalog.items()[0].status, Status::Disabled);
        assert_eq!(catalog.check("/a"), None);
        catalog.apply_scan("/unknown", scan(&["1"])).unwrap();
    }

    #[test]
    fn directories_cannot_be_added_again_with_another_spelling() {
        const SPELLINGS: [&str; 4] = ["/a/b", "/a/b/", "//a//b", "/a/./b"];
        for saved in SPELLINGS {
            let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
            catalog.add_item(item("A", saved)).unwrap();
            assert_eq!(catalog.items()[0].path, "/a/b");

            // Older versions of the app saved paths as they were entered.
            let mut store = SqliteStore::in_memory();
            store.add_item(&item("A", saved)).unwrap();
            let mut older = Catalog::load(store).unwrap();
            for added in SPELLINGS {
                assert!(catalog.add_item(item("B", added)).is_err(), "{added}");
                assert!(older.add_item(item("B", added)).is_err(), "{added}");
            }
        }
    }

    #[test]
    fn relative_paths_are_rejected() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        for path in ["a", "./a", "../a", "~/a"] {
            assert!(catalog.add_item(item("A", path)).is_err(), "{path}");
        }
        assert!(catalog.items().is_empty());
    }

    #[test]
    fn new_items_come_first_and_need_a_title_and_unique_path() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        assert!(catalog.add_item(item("", "/c")).is_err());
        assert!(catalog.add_item(item("C", "")).is_err());
        assert!(catalog.add_item(item("C", "/a")).is_err());

        let titles: Vec<&str> = catalog.items().iter().map(|item| &*item.title).collect();
        assert_eq!(titles, ["B", "A"]);
    }

    #[test]
    fn edits_keep_everything_but_the_title_and_tags() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("a")).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        let tags = vec!["a".into()];
        catalog.edit_item("/a", "New".into(), tags.clone()).unwrap();

        let too_many = vec!["a".into(); MAX_TAGS + 1];
        assert!(catalog.edit_item("/a", "".into(), Vec::new()).is_err());
        assert!(catalog.edit_item("/a", "X".into(), too_many).is_err());
        assert!(catalog.edit_item("/c", "X".into(), Vec::new()).is_err());

        let edited = ItemRecord {
            tags,
            ..item("New", "/a")
        };
        assert_eq!(catalog.items(), [item("B", "/b"), edited].map(Rc::new));

        // The tags can change without the title.
        catalog.edit_item("/a", "New".into(), Vec::new()).unwrap();
        assert!(catalog.items()[1].tags.is_empty());
        assert_saved(&mut catalog);
    }

    #[test]
    fn disabled_items_are_enabled_again_as_idle() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        let mut toggle = |path| {
            catalog.toggle_disabled(path).unwrap();
            [0, 1].map(|index| catalog.items()[index].status)
        };
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Disabled]);
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Idle]);
        assert_eq!(toggle("/a"), [Status::Enabled, Status::Disabled]);
        assert!(catalog.toggle_disabled("/c").is_err());
    }

    #[test]
    fn processing_locks_idle_items_and_enables_them() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        let idle = idle_item("A", "/a");
        catalog.add_item(idle.clone()).unwrap();
        catalog.add_item(item("B", "/b")).unwrap();
        assert!(catalog.start_processing("/b").is_err());
        assert!(catalog.start_processing("/c").is_err());

        catalog.start_processing("/a").unwrap();
        assert!(catalog.is_processing("/a") && !catalog.is_processing("/b"));
        assert!(catalog.start_processing("/a").is_err());
        assert!(catalog.toggle_disabled("/a").is_err());
        assert!(catalog.edit_item("/a", "X".into(), Vec::new()).is_err());
        assert_eq!(*catalog.items()[1], idle);
        // Other items aren't locked.
        catalog.toggle_disabled("/b").unwrap();

        catalog.plan_processing("/a", scan(&[])).unwrap();
        assert!(!catalog.process_next("/a").unwrap());
        assert!(!catalog.is_processing("/a"));
        assert_eq!(*catalog.items()[1], item("A", "/a"));
        catalog.toggle_disabled("/a").unwrap();
    }

    #[test]
    fn disabled_items_cannot_be_added_again() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_item(item("A", "/a")).unwrap();
        catalog.toggle_disabled("/a").unwrap();
        let error = catalog.add_item(item("B", "/a")).unwrap_err();
        assert!(error.contains("disabled"), "{error}");
        assert_eq!(catalog.items().len(), 1);
    }

    #[test]
    fn tag_names_are_unique_ignoring_case() {
        let mut catalog = Catalog::load(SqliteStore::in_memory()).unwrap();
        catalog.add_tag(tag("Rust")).unwrap();
        assert!(catalog.add_tag(tag("rust")).is_err());
        assert!(catalog.add_tag(tag("")).is_err());
        assert_eq!(catalog.tags().len(), 1);
    }

    #[test]
    fn failed_saves_change_nothing() {
        struct BrokenStore;
        impl Store for BrokenStore {
            fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                let items = vec![item("Saved", "/saved"), idle_item("Idle", "/idle")];
                Ok((items, Vec::new()))
            }
            fn add_item(&mut self, _: &ItemRecord) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn add_tag(&mut self, _: &Tag) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn edit_item(&mut self, _: &str, _: &str, _: &[SharedString]) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn set_status(&mut self, _: &str, _: Status) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn set_mount_point(&mut self, _: &str, _: Option<&str>) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn documents(&mut self, _: &str) -> io::Result<HashSet<SharedString>> {
                Ok(HashSet::new())
            }
            fn add_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn remove_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
        }

        let mut catalog = Catalog::load(BrokenStore).unwrap();
        let before = catalog.items().to_vec();
        assert!(catalog.add_item(item("A", "/a")).is_err());
        assert!(catalog.add_tag(tag("a")).is_err());
        assert!(catalog.toggle_disabled("/saved").is_err());
        let edited = catalog.edit_item("/saved", "New".into(), Vec::new());
        assert!(edited.is_err());
        // There is nothing to save here.
        let unchanged = catalog.edit_item("/saved", "Saved".into(), Vec::new());
        assert!(unchanged.is_ok());
        for names in [&[][..], &["1", "2"]] {
            assert!(process(&mut catalog, "/idle", names).is_err());
            assert!(!catalog.is_processing("/idle"));
        }
        // What is left to do is still known.
        let pending = catalog.check("/idle").unwrap().clone().unwrap();
        assert_eq!(pending.new, 2);
        assert_eq!(catalog.items(), before);
        assert!(catalog.tags().is_empty());
    }

    #[test]
    fn scans_that_cannot_be_saved_are_not_shown_as_up_to_date() {
        #[derive(Clone, Copy, PartialEq)]
        enum Broken {
            Documents,
            MountPoint,
            Status,
        }
        impl Broken {
            fn fail_if(self, broken: Self) -> io::Result<()> {
                if self == broken {
                    return Err(io::Error::other("database is locked"));
                }
                Ok(())
            }
        }
        impl Store for Broken {
            fn load(&mut self) -> io::Result<(Vec<ItemRecord>, Vec<Tag>)> {
                Ok((vec![item("A", "/a")], Vec::new()))
            }
            fn add_item(&mut self, _: &ItemRecord) -> io::Result<()> {
                Ok(())
            }
            fn add_tag(&mut self, _: &Tag) -> io::Result<()> {
                Ok(())
            }
            fn edit_item(&mut self, _: &str, _: &str, _: &[SharedString]) -> io::Result<()> {
                Ok(())
            }
            fn set_status(&mut self, _: &str, _: Status) -> io::Result<()> {
                self.fail_if(Self::Status)
            }
            fn set_mount_point(&mut self, _: &str, _: Option<&str>) -> io::Result<()> {
                self.fail_if(Self::MountPoint)
            }
            fn documents(&mut self, _: &str) -> io::Result<HashSet<SharedString>> {
                self.fail_if(Self::Documents).map(|()| HashSet::new())
            }
            fn add_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Ok(())
            }
            fn remove_document(&mut self, _: &str, _: &str) -> io::Result<()> {
                Ok(())
            }
        }

        for broken in [Broken::Documents, Broken::MountPoint, Broken::Status] {
            let mut catalog = Catalog::load(broken).unwrap();
            let found = Scan {
                mount_point: Some("/".into()),
                ..scan(&["1"]).unwrap()
            };
            let error = catalog.apply_scan("/a", Ok(found)).unwrap_err();
            assert!(error.contains("database is locked"), "{error}");
            assert_eq!(catalog.items()[0].status, Status::Enabled);
            // The row says why, and it isn't scanned again right away.
            let check = catalog.check("/a");
            assert_eq!(check, Some(&Err(CheckError::Store(error))));
        }
    }
}
