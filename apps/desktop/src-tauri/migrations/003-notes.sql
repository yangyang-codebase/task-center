-- EP24 inspiration pool: notes, and read-only converted records.
--
-- Migration chain note: 002 is reserved for the archive migration (EP16) on the
-- shared content-database chain. This file is 003 so the two can land in either
-- order; the runner applies migrations by the versions it actually ships.
--
-- `tasks.converted_at` is NULL for an active task. A non-NULL value marks a
-- read-only conversion record: identity, progress, pool and task_history stay
-- exactly as they were at conversion time, and the two triggers below make the
-- row immutable even for a connection that bypasses TaskStore.

CREATE TABLE notes (
    id TEXT PRIMARY KEY NOT NULL,
    -- The idempotency key of the conversion that produced this note. NULL for a
    -- note the user typed directly, so several typed notes never collide.
    creation_key TEXT UNIQUE,
    title TEXT NOT NULL CHECK (length(trim(title)) > 0),
    body TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

ALTER TABLE tasks ADD COLUMN converted_at TEXT;

CREATE TRIGGER tasks_converted_readonly BEFORE UPDATE ON tasks
WHEN OLD.converted_at IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'converted_record_read_only');
END;

CREATE TRIGGER tasks_converted_nodelete BEFORE DELETE ON tasks
WHEN OLD.converted_at IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'converted_record_not_deletable');
END;

PRAGMA user_version = 3;
