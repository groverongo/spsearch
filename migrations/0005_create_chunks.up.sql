-- The parts of each document, with their embeddings. A document and its chunks
-- are saved together, so every document in the table is complete.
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

-- So far, only the names of documents were saved. Without them, directories are
-- idle after the next scan, and processing them adds the chunks.
DELETE FROM documents;
