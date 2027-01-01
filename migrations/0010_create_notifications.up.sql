-- Messages about what happened in the background, for the Inbox page. Dismissing
-- one deletes it.
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN (
        'processed', 'processing_failed', 'searched', 'search_failed'
    )),
    -- Why processing failed, and only then.
    reason TEXT CHECK (reason IN (
        'scan', 'unreadable_documents', 'missing_directory', 'embedder', 'store'
    )),
    message TEXT NOT NULL,
    -- What the user did that led to it, if that was saved.
    action_id INTEGER REFERENCES actions (id),
    -- Nanoseconds since 1970 in UTC.
    created_at INTEGER NOT NULL,
    CHECK ((kind = 'processing_failed') = (reason IS NOT NULL))
) STRICT;
