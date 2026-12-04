CREATE TABLE sessions (
    host TEXT NOT NULL,
    lane TEXT NOT NULL,
    participant TEXT NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY (host, lane, participant)
) STRICT;

CREATE TABLE session_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    observed_through INTEGER NOT NULL CHECK (observed_through >= 0)
) STRICT;

INSERT INTO session_state VALUES (1, 0);
