-- Actions of keeping documents can't be kept, as their kind wasn't known before.
-- They have no notifications or steps, but anything linked to them would go too.
DELETE FROM notifications
WHERE action_id IN (SELECT id FROM actions WHERE kind = 'keep_documents');
DELETE FROM trace_events
WHERE action_id IN (SELECT id FROM actions WHERE kind = 'keep_documents');

-- As in the up migration, the table is replaced.
CREATE TABLE new_actions (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN (
        'create_item', 'start_processing', 'edit_item', 'disable_item', 'enable_item',
        'create_tag', 'ask'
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
SELECT id, kind, name, path, created_at FROM actions
WHERE kind != 'keep_documents';

DROP TABLE actions;
ALTER TABLE new_actions RENAME TO actions;
