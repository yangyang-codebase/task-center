CREATE TABLE study_sessions (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 128),
    mode TEXT NOT NULL CHECK (mode IN ('stopwatch', 'countdown')),
    target_seconds INTEGER,
    started_at_ms INTEGER NOT NULL CHECK (started_at_ms >= 0),
    ended_at_ms INTEGER NOT NULL CHECK (ended_at_ms BETWEEN started_at_ms + 1000 AND 253402300799999),
    completed INTEGER NOT NULL CHECK (completed IN (0, 1)),
    CHECK (
        (mode = 'stopwatch' AND target_seconds IS NULL AND completed = 1)
        OR (mode = 'countdown' AND target_seconds IS NOT NULL
            AND target_seconds BETWEEN 60 AND 28800 AND target_seconds % 60 = 0
            AND ((completed = 1 AND ended_at_ms - started_at_ms = target_seconds * 1000)
                OR (completed = 0 AND ended_at_ms - started_at_ms < target_seconds * 1000)))
    )
) STRICT;

CREATE INDEX study_sessions_ended_idx ON study_sessions (ended_at_ms);

PRAGMA user_version = 13;
