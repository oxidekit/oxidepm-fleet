CREATE TABLE messages (
    id TEXT PRIMARY KEY CHECK (length(id) = 32),
    recipient TEXT NOT NULL CHECK (length(recipient) BETWEEN 1 AND 40),
    payload BLOB NOT NULL CHECK (length(payload) BETWEEN 2 AND 32768),
    untrusted INTEGER NOT NULL CHECK (untrusted = 1),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at AND expires_at - created_at <= 604800),
    state TEXT NOT NULL CHECK (state IN ('pending', 'delivered', 'acknowledged', 'expired')),
    retries INTEGER NOT NULL CHECK (retries BETWEEN 0 AND 3),
    delivered_at INTEGER,
    acked_at INTEGER,
    CHECK ((state = 'acknowledged') = (acked_at IS NOT NULL)),
    CHECK (state != 'delivered' OR delivered_at IS NOT NULL)
) STRICT;

CREATE INDEX messages_inbox ON messages (recipient, state, created_at, id);
CREATE INDEX messages_expiry ON messages (expires_at, id);
CREATE INDEX messages_retry ON messages (delivered_at, id) WHERE state = 'delivered';
