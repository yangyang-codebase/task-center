-- EP56 F11b: A/B/C reminder mode per task and the reminder events that fired.
--
-- `task_reminders` holds the chosen mode; a task without a row is treated as
-- 'C' (in-app only), so every deadline created before this migration keeps the
-- behaviour it had. `reminder_events` is the fact table: `due_date` is the
-- deadline date the decision was made for and `fired_on` the local date the
-- reminder fired, so an A reminder can fire once per natural date and a B
-- reminder once per due date. `mode`, `outcome` and both dates are validated in
-- Rust (the `pool` precedent), not with CHECK constraints.
CREATE TABLE task_reminders (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    mode TEXT NOT NULL DEFAULT 'C',
    revision INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE reminder_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    mode TEXT NOT NULL,
    due_date TEXT NOT NULL,
    fired_on TEXT NOT NULL,
    outcome TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- One row per (task, mode, due date, firing date). This is what makes a repeated
-- check or a repeated record call harmless instead of a second reminder.
CREATE UNIQUE INDEX reminder_events_dedupe
    ON reminder_events (task_id, mode, due_date, fired_on);

PRAGMA user_version = 8;
