-- Codex may update only explicitly granted tasks. A copy is a new task and
-- therefore receives no grant. Conversion remains checked at the write boundary.
CREATE TABLE codex_grants (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    granted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Keep only the requested progress facts; credentials and task descriptions
-- never enter this table. Retention is enforced by the application.
CREATE TABLE codex_progress_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    previous_progress INTEGER NOT NULL CHECK (previous_progress BETWEEN 0 AND 100),
    new_progress INTEGER NOT NULL CHECK (new_progress BETWEEN 0 AND 100)
);
CREATE INDEX codex_progress_events_time ON codex_progress_events(changed_at);

-- A successful request can be retried after a lost response without applying the
-- update twice. A different payload using the same key must be rejected.
CREATE TABLE codex_requests (
    request_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    expected_revision INTEGER NOT NULL,
    requested_progress INTEGER NOT NULL CHECK (requested_progress BETWEEN 0 AND 100),
    result_revision INTEGER NOT NULL,
    result_progress INTEGER NOT NULL CHECK (result_progress BETWEEN 0 AND 100),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX codex_requests_time ON codex_requests(created_at);

PRAGMA user_version = 9;
