# Local presence

Configure participants in `$FLEET_HOME/participants.json`, a private
`0600` file. The Fleet home and its presence and identity directories use
`0700`.

```json
{
  "schema": 1,
  "participants": [
    {
      "id": {"host": "local", "lane": "build", "participant": "runner"},
      "cadence": "automated",
      "account": "operator"
    }
  ]
}
```

Publish with `fleet beat --host local --lane build --participant runner --state busy`.
States are `idle`, `busy`, `waiting-input`, and `unknown`. Model and workflow
labels are optional. A workflow start time is an optional Unix timestamp in
seconds. Automated writers can publish every 15 seconds and on activity
changes. An automated beat expires after 60 seconds. Set cadence to `human`
for explicit human check-ins that expire after 15 minutes.

Fleet writes one versioned `0600` record per tuple in `presence/`. Filenames
join the host, lane, and participant labels with `~`. Fleet writes the complete
record before replacing the previous file and serializes writers to advance
each sequence. The reader checks the opened file, limits it to 4 KiB, requires
registered labels and matching filenames, and reports rejected files as counts
by reason.

The receiver records when it first saw each sequence. It uses the earlier of
the producer time and first observation for age, and refuses timestamps over
five minutes ahead. Receiver state survives a restart. Repeated observations
preserve age. A missing, expired or rejected record shows unknown activity.
A participant that disappeared must publish a new sequence to become current
again.

`IdentityBook::enroll` registers the expected address for an account label.
`IdentityBook::check` compares an explicitly supplied address. Both accept
unquoted ASCII addresses and compare domains without case distinctions. It stores an installation salt, a salted comparison value and
a masked label of the form `n***@e***.invalid`. A check returns the masked label,
result, time and a mismatch flag. The flag is for display.

Supply a private `$FLEET_HOME/meters.json` file when an external collector has
readings. The file uses mode `0600` and is limited to 64 KiB.

```json
{
  "schema": 1,
  "meters": [
    {
      "account": "operator",
      "window": "5h",
      "used_pct": 42,
      "observed_at": 1767225600,
      "expires_at": 1767225900
    }
  ]
}
```

Windows are `5h` and `7d`. Usage is 0–100 or null. Times are Unix seconds.
A meter without a reading is unavailable. Expiry or a failed refresh leaves
the reader's last accepted value available as stale with its original age.

These records are local observations. Processes running under the same Linux
user can replace files or publish their own activity reports. An identity
result depends on the explicitly supplied address.
