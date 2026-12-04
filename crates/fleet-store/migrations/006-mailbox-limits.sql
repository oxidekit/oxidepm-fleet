ALTER TABLE messages RENAME TO prior_messages;

CREATE TABLE messages (
    id TEXT PRIMARY KEY CHECK (length(id) = 32),
    recipient TEXT NOT NULL CHECK (length(recipient) BETWEEN 1 AND 64),
    payload BLOB NOT NULL CHECK (length(payload) BETWEEN 2 AND 32768),
    untrusted INTEGER NOT NULL CHECK (untrusted = 1),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at AND expires_at - created_at <= 604800),
    state TEXT NOT NULL CHECK (state IN ('pending', 'delivered', 'acknowledged', 'expired')),
    retries INTEGER NOT NULL CHECK (retries BETWEEN 0 AND 3),
    delivered_at INTEGER,
    acked_at INTEGER,
    bound INTEGER NOT NULL DEFAULT 0 CHECK (bound IN (0, 1)),
    deferred INTEGER NOT NULL DEFAULT 0 CHECK (deferred IN (0, 1)),
    pair_id TEXT,
    CHECK ((state = 'acknowledged') = (acked_at IS NOT NULL)),
    CHECK (state != 'delivered' OR delivered_at IS NOT NULL)
) STRICT;

INSERT INTO messages
    (id, recipient, payload, untrusted, created_at, expires_at, state, retries, delivered_at, acked_at)
    SELECT id, recipient, payload, untrusted, created_at, expires_at, state, retries, delivered_at, acked_at
    FROM prior_messages ORDER BY rowid;

DROP TABLE prior_messages;

CREATE INDEX messages_inbox ON messages (recipient, state, created_at, id);
CREATE INDEX messages_expiry ON messages (expires_at, id);
CREATE INDEX messages_retry ON messages (delivered_at, id) WHERE state = 'delivered';

CREATE TABLE mailbox_buckets (
    sender TEXT PRIMARY KEY,
    balance INTEGER NOT NULL CHECK (balance >= 0),
    at INTEGER NOT NULL CHECK (at >= 0),
    denied INTEGER NOT NULL CHECK (denied >= 0)
) STRICT;

CREATE TABLE mailbox_threads (
    id TEXT PRIMARY KEY CHECK (length(id) = 32),
    low TEXT NOT NULL,
    high TEXT NOT NULL,
    activity_at INTEGER NOT NULL CHECK (activity_at >= 0),
    paused_at INTEGER,
    UNIQUE (low, high)
) STRICT;

CREATE TABLE mailbox_activity (
    thread TEXT NOT NULL REFERENCES mailbox_threads(id),
    sent_at INTEGER NOT NULL CHECK (sent_at >= 0)
) STRICT;
CREATE INDEX mailbox_activity_time ON mailbox_activity (thread, sent_at);

CREATE TABLE mailbox_notices (
    recipient TEXT PRIMARY KEY,
    last_at INTEGER NOT NULL CHECK (last_at >= 0),
    unreported INTEGER NOT NULL CHECK (unreported >= 0)
) STRICT;
CREATE INDEX messages_pair ON messages (pair_id) WHERE deferred = 1;
