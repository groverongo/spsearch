-- Forgets what the files of documents were like.
ALTER TABLE documents DROP COLUMN seen_at;
ALTER TABLE documents DROP COLUMN file_hash;
ALTER TABLE documents DROP COLUMN modified;
ALTER TABLE documents DROP COLUMN size;
