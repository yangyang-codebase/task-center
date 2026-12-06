-- EP41 review: a schedule block request must be idempotent, so a retry cannot
-- plan the same time twice. The key mirrors the task `creation_key` contract.
ALTER TABLE task_blocks ADD COLUMN creation_key TEXT;

CREATE UNIQUE INDEX task_blocks_creation_key
    ON task_blocks (creation_key)
    WHERE creation_key IS NOT NULL;

PRAGMA user_version = 6;
