-- The steps of each job that the user started, for the Audit page: processing a
-- directory or a search.
CREATE TABLE trace_events (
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

CREATE INDEX trace_events_by_action ON trace_events (action_id);
