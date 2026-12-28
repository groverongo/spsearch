-- What the user searched for on the Ask page. Only finished searches are saved.
CREATE TABLE queries (
    id INTEGER PRIMARY KEY,
    text TEXT NOT NULL,
    -- When it was sent, in nanoseconds since 1970 in UTC.
    created_at INTEGER NOT NULL
) STRICT;

-- The documents each query found, as they were then. They're not linked to
-- `documents`, as rows there are deleted when a directory is disabled or a file
-- disappears, which mustn't change the history.
CREATE TABLE query_documents (
    query_id INTEGER NOT NULL REFERENCES queries (id) ON DELETE CASCADE,
    -- The order within the results, starting at 0 with the best one.
    position INTEGER NOT NULL,
    directory_id INTEGER NOT NULL REFERENCES directories (id),
    -- The document's path, relative to the directory.
    name TEXT NOT NULL,
    -- From 0 to 1.
    score REAL NOT NULL,
    matching_chunks INTEGER NOT NULL,
    chunk_count INTEGER NOT NULL,
    PRIMARY KEY (query_id, position)
) STRICT, WITHOUT ROWID;
