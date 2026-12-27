-- Replaces the table, as dropping the column would leave its comment behind.
CREATE TABLE new_directories (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('enabled', 'idle', 'disabled')),
    -- Nanoseconds since the Unix epoch.
    created_at INTEGER NOT NULL
) STRICT;

INSERT INTO new_directories (id, title, path, status, created_at)
SELECT id, title, path, status, created_at FROM directories;

DROP TABLE directories;
ALTER TABLE new_directories RENAME TO directories;
