-- Unregisters all documents, as the text of their chunks isn't known here.
DELETE FROM documents;
ALTER TABLE documents DROP COLUMN hash;

DROP TABLE chunks;
CREATE TABLE chunks (
    id INTEGER PRIMARY KEY,
    document_id INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    -- How the embedding was made. Only those made the same way can be compared.
    approach TEXT NOT NULL,
    -- The order within the document, starting at 0.
    position INTEGER NOT NULL,
    text TEXT NOT NULL,
    -- 32-bit floating point numbers, in little-endian order.
    embedding BLOB NOT NULL,
    UNIQUE (document_id, approach, position)
) STRICT;
