-- EP41 schedule blocks: one task may own several planned time blocks.
--
-- The table is deliberately a superset of the open D9 choice: a product rule that
-- allows only one block per task can be enforced in the command layer, while a
-- later switch to several blocks never needs another migration.
--
-- Times are local wall-clock strings (`YYYY-MM-DDTHH:MM`, no zone), matching the
-- `local_today()` semantics the settlement uses. A block may cross midnight: the
-- end date is allowed to be later than the start date.
CREATE TABLE task_blocks (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    revision INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX task_blocks_task ON task_blocks (task_id);
CREATE INDEX task_blocks_start ON task_blocks (start_at);

PRAGMA user_version = 5;
