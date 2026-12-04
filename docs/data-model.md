# Local records and audit storage

Fleet's local records use `schema: 1`, closed field sets, and Unix seconds.
Lane rows mirror the web view and inherit their version from the lane
document. They carry the app ID, name, state, dependencies, process summary,
commit, verdict, and source freshness. Lane timestamps use RFC 3339.
Agent, AccountLabel, Hold,
QuotaMeter, Gate, and Plan record labels and observed or configured state.
Message carries untrusted text. Session records reported activity and an
identity result. HostStatus contains an allow-listed summary. Handoff rights
describe read-status, deliver-message, and work-in-own-branch as data.
AuditEntry records a typed event and its place in the local chain.

Display text carries `untrusted: true` and a UTF-8 byte limit. Fleet screens
the original value and the cleaned value for private data. Labels have a
separate ASCII allow-list. Known credential formats and full email addresses
are rejected. Public identifiers and hashes remain valid. The committed
schemas describe the JSON structure. The Rust types also enforce byte limits
and screen for private values.

The audited store uses SQLite WAL in a directory owned by the effective
user with mode `0700`. The database and its sidecar files use `0600`. Parent directories must
be controlled by the effective user or root. Sticky directories are allowed.
Opening the store applies pending schema migrations in a transaction. A
database from a newer schema is refused.

The audit table appends a sequence and hash together. Each hash covers the
previous hash and the canonical JSON event bytes. Retention is disabled by
default. A caller can set `audit_keep_days` and explicitly compact the
expired prefix. The transaction retains the last removed sequence and hash
as the anchor for verification and continued appends.

Verification detects an inconsistent chain. The directory owner can still
replace the database or rewrite the chain, so the store's guarantees apply
to ordinary callers and accidental corruption.
