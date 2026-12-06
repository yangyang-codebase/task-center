-- One explicit decision per task and local date. Merely displaying a prompt
-- never moves a task and never records a decision.
CREATE TABLE planned_prompt_responses (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    prompt_date TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('move', 'skip')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (task_id, prompt_date)
);

PRAGMA user_version = 10;
