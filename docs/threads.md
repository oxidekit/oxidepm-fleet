# Mailbox threads

`fleet msg send` queues a local message. Fleet also refreshes the
recipient's private inbox file at `FLEET_HOME/inbox/RECIPIENT.json`.
The directory has mode `0700` and files have mode `0600`. Each file is an
atomic JSON snapshot of up to 128 recent active messages with their
delivery state and expiry time. Consumers should honor the expiry time.
Message bodies carry an untrusted mark.

Run `fleet inbox RECIPIENT` to read the mailbox and record delivery.
`fleet msg ack MESSAGE --by RECIPIENT` acknowledges one message. The file
refreshes on sends, inbox reads, acknowledgments, and thread resumes.
If a file refresh fails, the CLI still uses SQLite and prints the file
error. Another inbox read can refresh the file after the fault is fixed.

Open a mailbox thread from the Fleet dashboard or run
`fleet thread show THREAD`. Add `--json` for structured output. The web
JSON route is `/api/threads/THREAD`. The timeline orders up to 128
messages, their acknowledgments, and up to 256 recorded lane events in
that window. It shows the sender label, host, masked account label,
and the age in whole minutes of each unacknowledged message. Host and
account details come from a unique fresh session at send time. Missing
or ambiguous details appear as unknown. The mailbox and dashboard are
local views of peer-supplied text. Message text stays untrusted.

Join a conversation by sending a message with its thread identifier.

```sh
fleet msg send --from operator --to builder --kind notice --thread THREAD --text 'I can help'
```

## Relay requests

When a terminal is the only available route, an operator can store a
request for an active message from the local inbox.

```sh
fleet thread request-relay MESSAGE --recipient builder --target build-seat --peer workstation
```

The command returns the message identifier, target and peer labels,
body byte count, SHA-256, request time, and the status
`relay adapter not available`. Repeating the same request keeps the
first record. The request stores a digest and size of the queued body.
Normal mailbox delivery and acknowledgment still apply.

Automatic terminal delivery is not implemented yet and awaits an approved
relay adapter.
