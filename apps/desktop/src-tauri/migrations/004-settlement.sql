-- EP25 midnight settlement: application metadata.
--
-- The first consumer is `last_settled_date` (a local `YYYY-MM-DD` date). The
-- settlement code records the local date it last processed there, so repeating
-- the same day is a no-op and a restart cannot settle the same boundary twice.
-- The table stays generic on purpose: a second real consumer would decide
-- whether a typed API is worth adding.
CREATE TABLE app_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

PRAGMA user_version = 4;
