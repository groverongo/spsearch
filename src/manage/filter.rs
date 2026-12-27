use std::collections::BTreeSet;

use gpui::SharedString;
use jiff::{SignedDuration, Timestamp, civil::DateTime, tz::TimeZone};

use crate::store::{ItemRecord, Status};

const ONE_MINUTE: SignedDuration = SignedDuration::from_mins(1);

/// Everything needed to request a filtered list of items. The default shows
/// enabled items, whatever their tags and creation time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemFilter {
    pub status: StatusFilter,
    /// Items must have at least one of these, unless it's empty.
    pub tags: BTreeSet<SharedString>,
    pub created: Option<CreatedRange>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StatusFilter {
    /// Enabled items, idle or not, unless `only_idle` is set.
    Enabled {
        only_idle: bool,
    },
    Disabled,
}

impl Default for StatusFilter {
    fn default() -> Self {
        Self::Enabled { only_idle: false }
    }
}

impl StatusFilter {
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled { .. })
    }

    pub fn is_only_idle(self) -> bool {
        self == Self::Enabled { only_idle: true }
    }

    fn matches(self, status: Status) -> bool {
        match self {
            Self::Enabled { only_idle: false } => status != Status::Disabled,
            Self::Enabled { only_idle: true } => status == Status::Idle,
            Self::Disabled => status == Status::Disabled,
        }
    }
}

/// Creation times from `from` up to, but not including, `until`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CreatedRange {
    pub from: Timestamp,
    pub until: Timestamp,
}

impl ItemFilter {
    /// Keeps `only_idle` if enabled items are already shown.
    pub fn show_enabled(&mut self) {
        if !self.status.is_enabled() {
            self.status = StatusFilter::default();
        }
    }

    pub fn show_disabled(&mut self) {
        self.status = StatusFilter::Disabled;
    }

    /// Idle items are enabled, so this also switches away from disabled ones.
    pub fn toggle_only_idle(&mut self) {
        self.status = StatusFilter::Enabled {
            only_idle: !self.status.is_only_idle(),
        };
    }

    pub fn toggle_tag(&mut self, tag: SharedString) {
        if !self.tags.remove(&tag) {
            self.tags.insert(tag);
        }
    }

    pub fn matches(&self, item: &ItemRecord) -> bool {
        self.status.matches(item.status)
            && (self.tags.is_empty() || item.tags.iter().any(|tag| self.tags.contains(tag)))
            && self
                .created
                .is_none_or(|range| (range.from..range.until).contains(&item.created_at))
    }
}

impl CreatedRange {
    /// Covers `first` through the whole minute of `last`, in local time.
    pub fn from_local(
        first: DateTime,
        last: DateTime,
        time_zone: &TimeZone,
    ) -> Result<Self, jiff::Error> {
        Ok(Self {
            from: time_zone.to_timestamp(first)?,
            until: time_zone.to_timestamp(last)?.checked_add(ONE_MINUTE)?,
        })
    }

    /// The first and last minute covered, in local time.
    pub fn to_local(self, time_zone: &TimeZone) -> (DateTime, DateTime) {
        (
            time_zone.to_datetime(self.from),
            time_zone.to_datetime(self.until - ONE_MINUTE),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn item(status: Status, tags: &[&'static str], created_at: &str) -> ItemRecord {
        ItemRecord {
            title: "Title".into(),
            path: "/path".into(),
            tags: tags.iter().map(|tag| SharedString::from(*tag)).collect(),
            created_at: created_at.parse().unwrap(),
            status,
            document_count: 0,
            mount_point: None,
        }
    }

    #[test]
    fn status_filters_match_their_items() {
        let shown = |filter: StatusFilter| {
            [Status::Enabled, Status::Idle, Status::Disabled].map(|status| filter.matches(status))
        };
        assert_eq!(shown(StatusFilter::default()), [true, true, false]);
        assert_eq!(
            shown(StatusFilter::Enabled { only_idle: true }),
            [false, true, false]
        );
        assert_eq!(shown(StatusFilter::Disabled), [false, false, true]);
    }

    #[test]
    fn one_status_is_always_selected() {
        let mut filter = ItemFilter::default();
        filter.show_enabled();
        assert_eq!(filter.status, StatusFilter::Enabled { only_idle: false });
        filter.show_disabled();
        filter.show_disabled();
        assert_eq!(filter.status, StatusFilter::Disabled);
        filter.show_enabled();
        assert_eq!(filter.status, StatusFilter::Enabled { only_idle: false });
    }

    #[test]
    fn idle_belongs_to_enabled() {
        let mut filter = ItemFilter::default();
        filter.toggle_only_idle();
        filter.show_enabled();
        assert!(filter.status.is_only_idle());
        filter.toggle_only_idle();
        assert_eq!(filter.status, StatusFilter::Enabled { only_idle: false });

        filter.show_disabled();
        filter.toggle_only_idle();
        assert!(filter.status.is_only_idle());
    }

    #[test]
    fn any_selected_tag_matches() {
        let mut filter = ItemFilter::default();
        filter.toggle_tag("a".into());
        filter.toggle_tag("b".into());
        assert!(filter.matches(&item(Status::Enabled, &["b", "c"], "2026-12-01T00:00:00Z")));
        assert!(!filter.matches(&item(Status::Enabled, &["c"], "2026-12-01T00:00:00Z")));
    }

    #[test]
    fn created_range_is_local_and_covers_the_last_minute() {
        let time_zone = TimeZone::fixed(jiff::tz::offset(-5));
        let (first, last) = (
            date(2026, 12, 1).at(0, 0, 0, 0),
            date(2026, 12, 1).at(23, 59, 0, 0),
        );
        let range = CreatedRange::from_local(first, last, &time_zone).unwrap();
        assert_eq!(range.to_local(&time_zone), (first, last));

        let filter = ItemFilter {
            created: Some(range),
            ..Default::default()
        };
        let matches = |time| filter.matches(&item(Status::Enabled, &[], time));
        assert!(!matches("2026-12-01T04:59:59Z"));
        assert!(matches("2026-12-01T05:00:00Z"));
        assert!(matches("2026-12-02T04:59:59Z"));
        assert!(!matches("2026-12-02T05:00:00Z"));
    }
}
