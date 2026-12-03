CREATE TABLE audit_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    anchor_seq INTEGER NOT NULL CHECK (anchor_seq >= 0),
    anchor_hash BLOB NOT NULL CHECK (length(anchor_hash) = 32),
    tail_seq INTEGER NOT NULL CHECK (tail_seq >= anchor_seq),
    tail_hash BLOB NOT NULL CHECK (length(tail_hash) = 32),
    compacting INTEGER NOT NULL CHECK (compacting IN (0, 1))
) STRICT;

INSERT INTO audit_state VALUES (1, 0, zeroblob(32), 0, zeroblob(32), 0);

CREATE TABLE audit (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    at INTEGER NOT NULL CHECK (at >= 0),
    payload BLOB NOT NULL CHECK (length(payload) BETWEEN 2 AND 4096),
    prev_hash BLOB NOT NULL CHECK (length(prev_hash) = 32),
    hash BLOB NOT NULL CHECK (length(hash) = 32)
) STRICT;

CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit
BEGIN
    SELECT RAISE(ABORT, 'audit entries are append-only');
END;

CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit
WHEN (SELECT compacting FROM audit_state WHERE singleton = 1) IS NOT 1
BEGIN
    SELECT RAISE(ABORT, 'audit entries are append-only');
END;

CREATE TRIGGER audit_next_entry BEFORE INSERT ON audit
WHEN NEW.seq IS NOT (SELECT tail_seq + 1 FROM audit_state WHERE singleton = 1)
    OR NEW.prev_hash IS NOT (SELECT tail_hash FROM audit_state WHERE singleton = 1)
BEGIN
    SELECT RAISE(ABORT, 'audit entry must extend the chain');
END;

CREATE TRIGGER audit_advance_chain AFTER INSERT ON audit
BEGIN
    UPDATE audit_state SET tail_seq = NEW.seq, tail_hash = NEW.hash WHERE singleton = 1;
END;
