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

## Delivery limits and lane observations

The sender bucket refills at 20 messages per minute with a burst of 40.
Each refused send records the sender and the consecutive refusal count.
A recipient can have 500 pending messages. The oldest pending messages
expire first if the inbox exceeds the cap. The audit chain records inbox
cap expirations at most once per recipient per minute.

A thread pauses when an unordered pair of labels exchanges more than 12
messages in ten minutes. Fleet stores the message that triggers the pause
and later messages, holding delivery until a person runs
`fleet thread resume ID` from a terminal. Message expiry still applies.
Use `fleet thread list` to see the thread ID and pause. Inbox notices also
show the pause, on stderr when JSON output is selected.

Keep `mailbox.toml` in the Fleet home with mode `0600` to change the
defaults. Supported keys are `per_minute`, `burst`, `inbox_max`,
`loop_messages`, and `loop_minutes`, all positive integers.

Fleet checks the recipient against the latest lane observation at send
time. A recipient name of up to 64 lowercase letters, digits, dots,
underscores, or hyphens is accepted. An unseen lane is marked
`bound: false` and shown as “lane not seen.” The message can still reach
its local inbox. Terminal delivery is a separate integration.
