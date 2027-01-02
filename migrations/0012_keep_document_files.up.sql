-- What each document's file was like when its chunks were made, or when it was
-- last found unchanged, so that scans can tell whether it changed without
-- reading it. Documents registered before have none until their files are
-- checked.

-- In bytes.
ALTER TABLE documents ADD COLUMN size INTEGER;
-- When the file was last written, in nanoseconds since 1970 in UTC.
ALTER TABLE documents ADD COLUMN modified INTEGER;
-- The SHA-256 hash of the file's bytes. For text files, it's the same as hash.
ALTER TABLE documents ADD COLUMN file_hash BLOB;
-- When the file was looked at, in nanoseconds since 1970 in UTC. A write soon
-- before then may not have changed its size and time.
ALTER TABLE documents ADD COLUMN seen_at INTEGER;
