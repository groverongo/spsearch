//! Items, their documents, chunks and tags, searches with their history, what the
//! user did, and the rules they follow.
//!
//! This only depends on the standard library and on jiff, for times. It knows
//! nothing about where data is kept or how it's drawn.

mod audit;
mod chunks;
mod documents;
mod filter;
mod history;
mod item;
mod notification;
mod search;
mod tag;
mod trace;

pub use audit::{ACTION_BATCH_SIZE, Action, ActionId, ActionKind, SavedAction};
pub use chunks::{Chunk, DEFAULT_PARALLEL_EMBEDS, PARALLEL_EMBEDS, split};
pub use documents::{
    Changes, Contents, Document, FileStamp, FileState, Format, Formats, Hashing, ReadError,
    Registered, Renamed, Scan, ScanError, is_document,
};
pub use filter::{CreatedRange, ItemFilter};
pub use history::{DEFAULT_QUERY_BATCH_SIZE, QUERY_BATCH_SIZES, QueryId, SavedQuery};
pub use item::{ItemRecord, MAX_TAGS, Status, check_details, simplified_path};
pub use notification::{
    Event, FailureReason, NOTIFICATION_BATCH_SIZE, Notification, NotificationId, NotificationKind,
    SavedNotification,
};
pub use search::{DEFAULT_RESULT_LIMIT, DocumentMatch, RESULT_LIMITS, Ranking, check_query};
pub use tag::{Color, Tag};
pub use trace::{Outcome, Trace, TraceEvent, TraceKind, TraceStep, describe_duration};
