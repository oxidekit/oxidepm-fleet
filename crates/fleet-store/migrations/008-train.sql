CREATE TABLE merge_proposals (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 32),
    payload BLOB NOT NULL
) STRICT;
