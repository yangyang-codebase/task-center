-- Deleted tasks share the inactive marker with archives so every existing
-- schedule, reminder and settlement query continues to exclude them.
-- Membership in this table distinguishes trash from ordinary archives.
CREATE TABLE task_trash (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id),
    deleted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Restoring first removes membership inside the same transaction.
CREATE TRIGGER tasks_trashed_readonly BEFORE UPDATE ON tasks
WHEN EXISTS (SELECT 1 FROM task_trash WHERE task_id = OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'trashed_task_read_only');
END;

PRAGMA user_version = 12;
