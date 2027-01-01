//! Messages about what happened in the background, for the Inbox page.

use jiff::Timestamp;

use super::ActionId;

/// How many notifications are loaded at a time.
pub const NOTIFICATION_BATCH_SIZE: usize = 50;

/// Identifies a [`SavedNotification`]. A later notification has a higher one,
/// unless the newest was dismissed, as its id is then given again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NotificationId(pub i64);

/// Why processing an item didn't finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureReason {
    /// The item couldn't be scanned before processing started.
    Scan,
    /// Everything else was done, but some documents couldn't be read.
    UnreadableDocuments,
    /// The directory, or the drive it's on, went missing.
    MissingDirectory,
    /// The embedder failed, such as when the network is down.
    Embedder,
    /// Saving in the store failed.
    Store,
}

/// Something that happened that the user should hear about, even if no window
/// was open at the time.
#[derive(Clone, Debug, PartialEq)]
pub enum Event<'a> {
    /// Processing the item called `title` finished.
    Processed { title: &'a str, documents: usize },
    /// Processing an item stopped or finished incompletely. `message` already
    /// says which item and what went wrong.
    ProcessingFailed {
        reason: FailureReason,
        message: &'a str,
    },
    /// A search for `text` found `found` documents.
    Searched { text: &'a str, found: usize },
    /// A search for `text` failed.
    SearchFailed { text: &'a str, error: &'a str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationKind {
    Processed,
    ProcessingFailed(FailureReason),
    Searched,
    SearchFailed,
}

/// A message for the user about an [`Event`].
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub kind: NotificationKind,
    pub message: String,
    /// What the user did that led to it, as listed in the audit.
    pub action: Option<ActionId>,
    pub created_at: Timestamp,
}

/// How much of a query a message quotes, in characters.
const QUOTED_QUERY_LENGTH: usize = 60;

impl Notification {
    /// The notification about `event`, which followed `action`.
    pub fn from_event(event: Event, action: Option<ActionId>, created_at: Timestamp) -> Self {
        let (kind, message) = match event {
            Event::Processed { title, documents } => (
                NotificationKind::Processed,
                format!(
                    "Finished processing {title}. It has {}",
                    counted(documents, "document")
                ),
            ),
            Event::ProcessingFailed { reason, message } => (
                NotificationKind::ProcessingFailed(reason),
                message.to_owned(),
            ),
            Event::Searched { text, found } => (
                NotificationKind::Searched,
                format!("Found {} for “{}”", counted(found, "document"), quote(text)),
            ),
            Event::SearchFailed { text, error } => (
                NotificationKind::SearchFailed,
                format!("The search for “{}” failed: {error}", quote(text)),
            ),
        };
        Self {
            kind,
            message,
            action,
            created_at,
        }
    }
}

impl NotificationKind {
    /// A headline for notifications of this kind, such as on the desktop.
    pub fn title(self) -> &'static str {
        match self {
            NotificationKind::Processed => "Processing finished",
            NotificationKind::ProcessingFailed(_) => "Processing failed",
            NotificationKind::Searched => "Search finished",
            NotificationKind::SearchFailed => "Search failed",
        }
    }

    /// Whether it tells about something that went wrong.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            NotificationKind::ProcessingFailed(_) | NotificationKind::SearchFailed
        )
    }
}

pub(super) fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

/// The start of the query `text`, on one line.
pub(super) fn quote(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(QUOTED_QUERY_LENGTH) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedNotification {
    pub id: NotificationId,
    pub notification: Notification,
}

#[cfg(test)]
impl Notification {
    /// For tests where it doesn't matter what happened.
    pub fn example() -> Self {
        Self::from_event(
            Event::Searched {
                text: "example",
                found: 0,
            },
            None,
            Timestamp::UNIX_EPOCH,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notify(event: Event) -> Notification {
        Notification::from_event(event, Some(ActionId(7)), Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn processed_items_tell_how_many_documents_they_have() {
        let one = notify(Event::Processed {
            title: "Notes",
            documents: 1,
        });
        assert_eq!(one.kind, NotificationKind::Processed);
        assert_eq!(one.message, "Finished processing Notes. It has 1 document");
        assert_eq!(one.action, Some(ActionId(7)));

        let many = notify(Event::Processed {
            title: "Notes",
            documents: 3,
        });
        assert_eq!(
            many.message,
            "Finished processing Notes. It has 3 documents"
        );
    }

    #[test]
    fn processing_failures_keep_their_reason_and_message() {
        let failed = notify(Event::ProcessingFailed {
            reason: FailureReason::Embedder,
            message: "Processing Notes stopped",
        });
        assert_eq!(
            failed.kind,
            NotificationKind::ProcessingFailed(FailureReason::Embedder)
        );
        assert_eq!(failed.message, "Processing Notes stopped");
    }

    #[test]
    fn searches_quote_the_start_of_the_query_on_one_line() {
        let found = notify(Event::Searched {
            text: "  where\nis it ",
            found: 2,
        });
        assert_eq!(found.kind, NotificationKind::Searched);
        assert_eq!(found.message, "Found 2 documents for “where is it”");

        let long = "é".repeat(QUOTED_QUERY_LENGTH + 1);
        let failed = notify(Event::SearchFailed {
            text: &long,
            error: "offline",
        });
        assert_eq!(failed.kind, NotificationKind::SearchFailed);
        let quoted = format!("{}…", "é".repeat(QUOTED_QUERY_LENGTH));
        assert_eq!(
            failed.message,
            format!("The search for “{quoted}” failed: offline")
        );
    }
}
