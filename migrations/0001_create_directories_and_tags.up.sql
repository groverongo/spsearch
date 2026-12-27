CREATE TABLE directories (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('enabled', 'idle', 'disabled')),
    -- Nanoseconds since the Unix epoch.
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE tags (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description TEXT NOT NULL,
    -- 0xRRGGBBAA
    color INTEGER NOT NULL
) STRICT;

CREATE TABLE directory_tags (
    directory_id INTEGER NOT NULL REFERENCES directories (id),
    tag_id INTEGER NOT NULL REFERENCES tags (id),
    -- The order in which the directory's tags were chosen.
    position INTEGER NOT NULL,
    PRIMARY KEY (directory_id, tag_id)
) STRICT, WITHOUT ROWID;
