-- Isolated technical connectivity check only; not the application's task schema.
CREATE TABLE ep08_connectivity_check (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    marker TEXT NOT NULL
);
PRAGMA user_version = 1;
