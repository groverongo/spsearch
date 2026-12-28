use std::collections::{HashSet, VecDeque};

use super::Catalog;

/// How many directories to scan at the same time.
const MAX_SCANS: usize = 4;

/// Decides which items to scan next. Running the scans is up to the caller.
#[derive(Default)]
pub struct ScanQueue {
    /// Paths of the items to scan, starting with the most urgent.
    waiting: VecDeque<String>,
    running: HashSet<String>,
}

impl ScanQueue {
    /// Adds the items for which `is_needed`, apart from those that can't be
    /// scanned now or are about to be.
    pub fn add_where(&mut self, catalog: &Catalog, is_needed: impl Fn(&str) -> bool) {
        let waiting: HashSet<&String> = self.waiting.iter().collect();
        let needed: Vec<_> = catalog
            .items()
            .iter()
            .map(|item| &item.path)
            .filter(|path| {
                !self.running.contains(*path)
                    && !waiting.contains(path)
                    && is_needed(path)
                    && catalog.can_be_scanned(path)
            })
            .cloned()
            .collect();
        self.waiting.extend(needed);
    }

    /// Moves the item at `path` to the front, if it's waiting.
    pub fn prioritize(&mut self, path: &str) {
        if let Some(position) = self.waiting.iter().position(|waiting| waiting == path)
            && let Some(path) = self.waiting.remove(position)
        {
            self.waiting.push_front(path);
        }
    }

    /// Returns the path of the next item to scan, unless there is none or enough
    /// are being scanned. Call [`Self::finish`] once it's done.
    pub fn start_next(&mut self, catalog: &Catalog) -> Option<String> {
        if self.running.len() >= MAX_SCANS {
            return None;
        }
        while let Some(path) = self.waiting.pop_front() {
            // It may have been disabled or locked since it was added.
            if catalog.can_be_scanned(&path) {
                self.running.insert(path.clone());
                return Some(path);
            }
        }
        None
    }

    pub fn finish(&mut self, path: &str) {
        self.running.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapters::{
            disk::Disk,
            mock::{MockEmbedder, MockStore},
        },
        application::ports::Store,
        domain::{Action, ItemRecord, Status},
    };

    /// Has the items `/0`, `/1` and so on, in this order.
    fn catalog(count: usize) -> Catalog {
        let mut store = MockStore::empty();
        for index in (0..count).rev() {
            let item = ItemRecord {
                title: "Title".into(),
                path: format!("/{index}"),
                tags: Vec::new(),
                created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
                status: Status::Idle,
                document_count: 0,
                mount_point: None,
            };
            store.add_item(&item, &Action::example()).unwrap();
        }
        Catalog::load(store, Disk, MockEmbedder).unwrap()
    }

    #[test]
    fn only_some_scans_run_at_once() {
        let catalog = catalog(MAX_SCANS + 1);
        let mut queue = ScanQueue::default();
        queue.add_where(&catalog, |_| true);
        for index in 0..MAX_SCANS {
            assert_eq!(queue.start_next(&catalog), Some(format!("/{index}")));
        }
        assert_eq!(queue.start_next(&catalog), None);
        queue.finish("/0");
        assert_eq!(queue.start_next(&catalog), Some(format!("/{MAX_SCANS}")));
        queue.finish("/1");
        assert_eq!(queue.start_next(&catalog), None);
    }

    #[test]
    fn items_are_neither_queued_twice_nor_while_being_scanned() {
        let catalog = catalog(2);
        let mut queue = ScanQueue::default();
        queue.add_where(&catalog, |path| path == "/0");
        queue.add_where(&catalog, |_| true);
        assert_eq!(queue.start_next(&catalog).as_deref(), Some("/0"));
        queue.add_where(&catalog, |_| true);
        assert_eq!(queue.start_next(&catalog).as_deref(), Some("/1"));
        assert_eq!(queue.start_next(&catalog), None);
    }

    #[test]
    fn urgent_items_come_first_and_locked_ones_are_skipped() {
        let mut catalog = catalog(3);
        let mut queue = ScanQueue::default();
        queue.add_where(&catalog, |_| true);
        queue.prioritize("/2");
        queue.prioritize("/unknown");
        catalog.toggle_disabled("/0").unwrap();
        assert_eq!(queue.start_next(&catalog).as_deref(), Some("/2"));
        assert_eq!(queue.start_next(&catalog).as_deref(), Some("/1"));
        assert_eq!(queue.start_next(&catalog), None);
    }
}
