-- The wall-clock start stays fixed when the computer changes time zone.
-- A nullable duration means a legacy or unresolved block has not yet been
-- safely interpreted; its original start/end strings must remain intact.
ALTER TABLE task_blocks ADD COLUMN elapsed_minutes INTEGER
    CHECK (elapsed_minutes IS NULL OR elapsed_minutes BETWEEN 1 AND 1440);
ALTER TABLE task_blocks ADD COLUMN start_occurrence TEXT
    CHECK (start_occurrence IS NULL OR start_occurrence IN ('first', 'second'));
ALTER TABLE task_blocks ADD COLUMN end_occurrence TEXT
    CHECK (end_occurrence IS NULL OR end_occurrence IN ('first', 'second'));
ALTER TABLE task_blocks ADD COLUMN occurrence_zone TEXT;

PRAGMA user_version = 11;
