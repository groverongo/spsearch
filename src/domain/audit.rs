use jiff::Timestamp;

/// How many past actions are loaded at a time.
pub const ACTION_BATCH_SIZE: usize = 50;

/// Identifies a [`SavedAction`]. Later actions have higher ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    CreateItem,
    StartProcessing,
    EditItem,
    DisableItem,
    EnableItem,
    CreateTag,
    /// Sending a query, whether or not the search finishes.
    Ask,
    /// Keeping the chunks of documents whose files changed, rather than
    /// embedding them again.
    KeepDocuments,
}

/// Something that the user did. What the app does by itself isn't one.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub kind: ActionKind,
    /// The title of the item, the name of the tag or the text of the query, as it
    /// was right after the action.
    pub name: String,
    /// The path of the item, if it was about one, as titles aren't unique.
    pub path: Option<String>,
    pub created_at: Timestamp,
}

#[cfg(test)]
impl Action {
    /// For tests where it doesn't matter what the user did.
    pub fn example() -> Self {
        Self {
            kind: ActionKind::CreateTag,
            name: "Example".into(),
            path: None,
            created_at: Timestamp::UNIX_EPOCH,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedAction {
    pub id: ActionId,
    pub action: Action,
}
