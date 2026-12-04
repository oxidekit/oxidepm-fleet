CREATE TABLE handoffs (
    nonce TEXT PRIMARY KEY NOT NULL,
    peer TEXT NOT NULL,
    envelope BLOB NOT NULL,
    digest TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('offered', 'received', 'requested', 'granted', 'revoked')),
    approval_id TEXT UNIQUE
);
