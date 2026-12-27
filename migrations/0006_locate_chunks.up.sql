-- Chunks no longer keep a copy of their text, only where it is in the document.
-- It isn't known where the existing ones are, so all documents have to be
-- processed again.
DELETE FROM documents;

-- The SHA-256 hash of the file when its chunks were made. If it's different now,
-- the chunks may be somewhere else.
ALTER TABLE documents ADD COLUMN hash BLOB NOT NULL;

DROP TABLE chunks;
CREATE TABLE chunks (
    id INTEGER PRIMARY KEY,
    document_id INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    -- How the embedding was made. Only those made the same way can be compared.
    approach TEXT NOT NULL,
    -- The order within the document, starting at 0.
    position INTEGER NOT NULL,
    -- Where the text starts and ends, in bytes of the document's text as UTF-8.
    -- The end is exclusive.
    start_byte INTEGER NOT NULL,
    end_byte INTEGER NOT NULL,
    -- 32-bit floating point numbers, in little-endian order.
    embedding BLOB NOT NULL,
    UNIQUE (document_id, approach, position)
) STRICT;
