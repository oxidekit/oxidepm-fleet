CREATE TABLE observations (
    name TEXT PRIMARY KEY,
    payload BLOB NOT NULL,
    observed_at INTEGER NOT NULL CHECK (observed_at >= 0),
    source_stale INTEGER NOT NULL CHECK (source_stale IN (0, 1))
) STRICT;

CREATE TABLE observation_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    now INTEGER NOT NULL CHECK (now >= 0),
    failed_since INTEGER,
    down INTEGER NOT NULL CHECK (down IN (0, 1))
) STRICT;

INSERT INTO observation_state VALUES (1, 0, NULL, 0);
