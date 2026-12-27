//! Made-up items, until there is a real source for them.

use gpui::SharedString;

use super::item::{ItemRecord, Status};

pub fn items() -> Vec<ItemRecord> {
    [
        (
            "Design notes",
            "/home/user/documents/design",
            "2026-12-26T14:30:00Z",
            Status::Enabled,
            &["design", "notes"][..],
        ),
        (
            "Quarterly reports",
            "/home/user/documents/reports/2026",
            "2026-12-18T09:05:00Z",
            Status::Idle,
            &["finance", "pdf", "reports", "2026", "shared"][..],
        ),
        (
            "Source code",
            "/home/user/projects",
            "2026-12-02T21:45:00Z",
            Status::Enabled,
            &["code", "rust"][..],
        ),
        (
            "Old photos",
            "/mnt/archive/photos",
            "2026-11-14T17:20:00Z",
            Status::Disabled,
            &["images", "archive"][..],
        ),
        (
            "Meeting transcripts",
            "/home/user/documents/meetings",
            "2026-10-30T12:00:00Z",
            Status::Idle,
            &["notes", "shared"][..],
        ),
        (
            "Downloads",
            "/home/user/downloads",
            "2026-09-08T08:15:00Z",
            Status::Disabled,
            &[][..],
        ),
    ]
    .into_iter()
    .map(|(title, path, created_at, status, tags)| ItemRecord {
        title: title.into(),
        path: path.into(),
        tags: tags.iter().map(|tag| SharedString::from(*tag)).collect(),
        created_at: created_at.parse().expect("sample timestamps are valid"),
        status,
    })
    .collect()
}
