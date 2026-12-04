ALTER TABLE messages ADD COLUMN sender_host TEXT;
ALTER TABLE messages ADD COLUMN sender_account TEXT;

CREATE INDEX messages_thread ON messages (
    json_extract(CAST(payload AS TEXT), '$.thread'), created_at DESC, id
) WHERE deferred = 0;

CREATE TABLE relay_requests (
    message_id TEXT NOT NULL REFERENCES messages(id),
    target TEXT NOT NULL,
    peer TEXT NOT NULL,
    body_bytes INTEGER NOT NULL CHECK (body_bytes BETWEEN 0 AND 4096),
    sha256 BLOB NOT NULL CHECK (length(sha256) = 32),
    status TEXT NOT NULL CHECK (status = 'relay adapter not available'),
    requested_at INTEGER NOT NULL CHECK (requested_at >= 0),
    PRIMARY KEY (message_id, target, peer)
) STRICT;
