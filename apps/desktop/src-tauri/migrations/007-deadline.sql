-- EP48 F11a: one deadline per task, as a local calendar date only (D15-1).
--
-- The date means "before the end of that day"; no time of day, reminder or
-- notification state is stored. A separate table keeps the existing task
-- queries and the `tasks` row layout untouched.
CREATE TABLE task_deadlines (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    deadline_date TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

PRAGMA user_version = 7;
