# Lane observations

Fleet models schema 1 of the web adapter's lane document. The HTTP
endpoint is `GET /api/lanes`. The read-only command is
`oxidepm web lanes --json`. Its invocation reply places the same document
under `result`. Each document carries the schema version. WebSocket
frames use the `oxidepm.v1` protocol.

For local imports, run `fleet observe --fixture lane-document.json` with
a synthetic lane document. The observer subscribes before the initial
snapshot, refreshes after stream events and reconnects, and also polls on
a 30-second interval. It treats stream events as reasons to refresh.
They cannot update a lane directly. Refreshes run in series. Several
events during a refresh request one more read.

Fleet keeps the last observed lane and its receiver timestamp when a
source marks it stale. Otherwise the default age limit is three poll
intervals, with a minimum of 30 seconds. A source outage marks all rows
stale after 20 seconds by default. A good snapshot ends the outage.
The audit chain records outage transitions with row counts.

Live access is closed pending a read-only credential or endpoint. The
web adapter's current key also authorizes writes. Fleet refuses that
access before opening a key file or contacting the adapter. The loopback
HTTP and command implementations are exercised with a fake server and
fake command. Tests disable redirects and proxies, bound request time and
size, and require a same-user key file with mode `0600`.

Use `scripts/record-view-fixtures.sh SYNTHETIC_SNAPSHOT SYNTHETIC_EVENTS OUTPUT_DIR`
to package a synthetic HTTP document and its first 20 event frames.
The output directory must be new. The recorder saves event counters
and discards event payloads.
