-- Colors out of range can't be loaded. SQLite can't add a check to an existing
-- column, so this replaces the table, keeping the ids that directory_tags uses.
CREATE TABLE new_tags (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description TEXT NOT NULL,
    -- 0xRRGGBBAA
    color INTEGER NOT NULL CHECK (color BETWEEN 0 AND 0xFFFFFFFF)
) STRICT;

-- The mask brings any color already out of range back into it.
INSERT INTO new_tags (id, name, description, color)
SELECT id, name, description, color & 0xFFFFFFFF FROM tags;

DROP TABLE tags;
ALTER TABLE new_tags RENAME TO tags;
