# Local mailbox

A peer message is data, never an approval. Fleet stores messages in its local
SQLite database and cannot act on their text. The recipient label scopes mailbox
operations within the local installation. Linux account access to the Fleet
home governs who can read the underlying files.

Send with `fleet msg send --from runner --to operator --kind notice --text "Ready"`.
Use `--text-file FILE` for a regular UTF-8 file or `--text-file -` for stdin.
The supported kinds are `notice`, `request`, `answer`, and `handoff-offer`.
Bodies are limited to 4 KiB. Fleet removes terminal controls and bidirectional
formatting and checks the input for private values before storage.

`fleet inbox operator` lists pending messages and records delivery. Pass
`--all` to include history. `fleet msg show ID --recipient operator` reads
one message. Both commands support `--json` and include the untrusted flag
or banner with prefixed body lines. `fleet msg ack ID --by operator` records
an acknowledgment. Repeating it leaves the original acknowledgment in place.

An unacknowledged delivery may be offered again after 120 seconds, up to
three times. The default lifetime is one day. `--ttl` accepts seconds up to
seven days. Expired messages are kept in history. Audit entries include
labels, IDs and body size.
