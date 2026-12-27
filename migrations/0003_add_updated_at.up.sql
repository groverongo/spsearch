-- SQLite can only add a required column with a constant default, so this
-- replaces the table, keeping the ids that directory_tags uses.
CREATE TABLE new_directories (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('enabled', 'idle', 'disabled')),
    -- Nanoseconds since the Unix epoch.
    created_at INTEGER NOT NULL,
    -- When the title, tags or status last changed, in the same unit. Starts out
    -- as created_at.
    updated_at INTEGER NOT NULL
) STRICT;

INSERT INTO new_directories (id, title, path, status, created_at, updated_at)
SELECT id, title, path, status, created_at, created_at FROM directories;

DROP TABLE directories;
ALTER TABLE new_directories RENAME TO directories;
