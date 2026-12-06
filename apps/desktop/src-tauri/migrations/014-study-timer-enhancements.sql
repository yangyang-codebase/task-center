-- V1.1: crash-safe stopwatch state and editable/manual stopwatch metadata.
ALTER TABLE study_sessions ADD COLUMN source TEXT NOT NULL DEFAULT 'timer'
    CHECK (source IN ('timer', 'manual', 'edited'));
ALTER TABLE study_sessions ADD COLUMN note TEXT;

CREATE TABLE active_study_stopwatch (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    session_id TEXT NOT NULL UNIQUE,
    started_at_ms INTEGER NOT NULL CHECK (started_at_ms >= 0),
    last_heartbeat_ms INTEGER NOT NULL CHECK (last_heartbeat_ms >= started_at_ms)
);

-- V1.1 can split a long planned block around a removed whole Beijing day. Raise
-- the legacy one-day limit while retaining integer-minute and FK constraints.
CREATE TABLE task_blocks_v14 (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    revision INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    creation_key TEXT,
    elapsed_minutes INTEGER CHECK (elapsed_minutes IS NULL OR elapsed_minutes BETWEEN 1 AND 10080),
    start_occurrence TEXT CHECK (start_occurrence IS NULL OR start_occurrence IN ('first', 'second')),
    end_occurrence TEXT CHECK (end_occurrence IS NULL OR end_occurrence IN ('first', 'second')),
    occurrence_zone TEXT
);

INSERT INTO task_blocks_v14 (
    id, task_id, start_at, end_at, revision, created_at, updated_at,
    creation_key, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone
)
SELECT id, task_id, start_at, end_at, revision, created_at, updated_at,
       creation_key, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone
FROM task_blocks;

DROP TABLE task_blocks;
ALTER TABLE task_blocks_v14 RENAME TO task_blocks;
CREATE INDEX task_blocks_task ON task_blocks (task_id);
CREATE INDEX task_blocks_start ON task_blocks (start_at);
CREATE UNIQUE INDEX task_blocks_creation_key ON task_blocks (creation_key)
    WHERE creation_key IS NOT NULL;

-- All local/UI and existing Codex progress updates share this database trigger;
-- it records facts without expanding any Codex tool or permission.
CREATE TABLE task_progress_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES tasks(id),
    task_title TEXT NOT NULL,
    previous_progress INTEGER NOT NULL CHECK (previous_progress BETWEEN 0 AND 100),
    new_progress INTEGER NOT NULL CHECK (new_progress BETWEEN 0 AND 100),
    changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX task_progress_events_time ON task_progress_events(changed_at);
INSERT INTO task_progress_events (task_id, task_title, previous_progress, new_progress, changed_at)
SELECT e.task_id, t.title, e.previous_progress, e.new_progress, e.changed_at
FROM codex_progress_events e JOIN tasks t ON t.id=e.task_id;
CREATE TRIGGER tasks_record_progress AFTER UPDATE OF progress ON tasks
WHEN OLD.progress <> NEW.progress
BEGIN
    INSERT INTO task_progress_events (task_id, task_title, previous_progress, new_progress)
    VALUES (NEW.id, NEW.title, OLD.progress, NEW.progress);
END;

PRAGMA user_version = 14;
