-- The steps of updating and renaming documents can't be kept, as their kinds
-- weren't known before. As in the up migration, the table is replaced.
CREATE TABLE new_trace_events (
    id INTEGER PRIMARY KEY,
    -- The action that started the job.
    action_id INTEGER NOT NULL REFERENCES actions (id),
    kind TEXT NOT NULL CHECK (kind IN (
        'started', 'scanned', 'document_registered', 'document_removed',
        'document_skipped', 'finished', 'failed', 'interrupted', 'query_sent',
        'query_analyzed', 'compared', 'selected', 'search_failed', 'cancelled'
    )),
    -- Why processing failed, and only then.
    reason TEXT CHECK (reason IN (
        'scan', 'unreadable_documents', 'missing_directory', 'embedder', 'store'
    )),
    message TEXT NOT NULL,
    -- Nanoseconds since 1970 in UTC.
    created_at INTEGER NOT NULL,
    CHECK ((kind = 'failed') = (reason IS NOT NULL))
) STRICT;

INSERT INTO new_trace_events (id, action_id, kind, reason, message, created_at)
SELECT id, action_id, kind, reason, message, created_at FROM trace_events
WHERE kind NOT IN ('document_updated', 'document_renamed');

DROP TABLE trace_events;
ALTER TABLE new_trace_events RENAME TO trace_events;
CREATE INDEX trace_events_by_action ON trace_events (action_id);
