-- As in the up migration, the check can only be removed by replacing the table.
CREATE TABLE new_tags (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description TEXT NOT NULL,
    -- 0xRRGGBBAA
    color INTEGER NOT NULL
) STRICT;

INSERT INTO new_tags (id, name, description, color)
SELECT id, name, description, color FROM tags;

DROP TABLE tags;
ALTER TABLE new_tags RENAME TO tags;
