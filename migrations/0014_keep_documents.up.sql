-- The user can now keep documents whose files changed as they were. SQLite can't
-- change the check on kind, so this replaces the table, keeping its ids, which
-- notifications and trace_events use.
CREATE TABLE new_actions (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN (
        'create_item', 'start_processing', 'edit_item', 'disable_item', 'enable_item',
        'create_tag', 'ask', 'keep_documents'
    )),
    -- The title of the directory, the name of the tag or the text of the query.
    -- It's a copy, so that later changes don't affect it.
    name TEXT NOT NULL,
    -- The path of the directory, if it was about one.
    path TEXT,
    -- Nanoseconds since 1970 in UTC.
    created_at INTEGER NOT NULL
) STRICT;

INSERT INTO new_actions (id, kind, name, path, created_at)
SELECT id, kind, name, path, created_at FROM actions;

DROP TABLE actions;
ALTER TABLE new_actions RENAME TO actions;
