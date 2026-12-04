CREATE TABLE holds (
    source TEXT NOT NULL CHECK (source IN ('core', 'guard')),
    target TEXT NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY (source, target)
) STRICT;

CREATE TABLE hold_sources (
    source TEXT PRIMARY KEY CHECK (source IN ('core', 'guard')),
    observed_at INTEGER NOT NULL CHECK (observed_at >= 0)
) STRICT;

CREATE TABLE hold_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    generation INTEGER NOT NULL CHECK (generation >= 0)
) STRICT;

INSERT INTO hold_state VALUES (1, 0);

CREATE TABLE sticky (
    lane TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    agent TEXT NOT NULL,
    account TEXT NOT NULL,
    chosen_at INTEGER NOT NULL CHECK (chosen_at >= 0)
) STRICT;
