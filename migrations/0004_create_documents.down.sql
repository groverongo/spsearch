-- Unregisters all documents.
ALTER TABLE directories DROP COLUMN mount_point;
DROP TABLE documents;
