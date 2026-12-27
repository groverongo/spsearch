-- The documents registered so far. Processing a directory adds them one by one,
-- so after an interruption this is also where to continue.
CREATE TABLE documents (
    id INTEGER PRIMARY KEY,
    directory_id INTEGER NOT NULL REFERENCES directories (id),
    -- The document's path, relative to the directory.
    name TEXT NOT NULL,
    UNIQUE (directory_id, name)
) STRICT;

-- Where the drive with the directory was mounted when it was last scanned, to
-- tell an unmounted drive from an empty directory.
ALTER TABLE directories ADD COLUMN mount_point TEXT;
