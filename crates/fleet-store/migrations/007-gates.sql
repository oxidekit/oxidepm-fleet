CREATE TABLE gates (
    project TEXT NOT NULL,
    lane TEXT NOT NULL,
    revision TEXT NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY (project, lane, revision)
) STRICT;

CREATE TABLE gate_evidence (
    project TEXT NOT NULL,
    lane TEXT NOT NULL,
    revision TEXT NOT NULL,
    evidence TEXT NOT NULL,
    PRIMARY KEY (project, lane, revision, evidence),
    FOREIGN KEY (project, lane, revision) REFERENCES gates (project, lane, revision)
) STRICT;

CREATE TABLE gate_sampling (
    project TEXT PRIMARY KEY,
    low_seen INTEGER NOT NULL CHECK (low_seen >= 0),
    sampled INTEGER NOT NULL CHECK (sampled >= 0),
    held INTEGER NOT NULL CHECK (held >= 0 AND held <= sampled)
) STRICT;
