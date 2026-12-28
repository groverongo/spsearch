use std::ops::RangeInclusive;

use jiff::Timestamp;

/// How many past queries can be loaded at a time.
pub const QUERY_BATCH_SIZES: RangeInclusive<usize> = 10..=200;
/// How many past queries are loaded at a time unless the user chose otherwise.
pub const DEFAULT_QUERY_BATCH_SIZE: usize = 50;

/// Identifies a [`SavedQuery`]. Later queries have higher ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QueryId(pub i64);

/// A search that the user made. What it found is only loaded when needed.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedQuery {
    pub id: QueryId,
    pub text: String,
    /// When it was sent.
    pub created_at: Timestamp,
    /// How many documents it found.
    pub document_count: usize,
}
