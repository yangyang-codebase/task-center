-- Adds the optional archive marker to the task content database.
-- NULL means the task is active; a UTC timestamp means it was archived at that instant.
-- The source pool, progress and task_history are intentionally left untouched.
ALTER TABLE tasks ADD COLUMN archived_at TEXT;

PRAGMA user_version = 2;
