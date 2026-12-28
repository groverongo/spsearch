-- What the user did, for the Audit page.
CREATE TABLE actions (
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
