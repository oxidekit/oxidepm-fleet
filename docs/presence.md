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

## Session registry

Run `fleetd` to update the local session registry every five seconds.
Use `--once` to read a single fixture or `--interval-secs` to change the
interval. The registry joins registered participants with lane observations
by lane name. Each participant has a separate row. The row shows reported
activity and heartbeat age alongside observed process state, output age,
and stuck status. A missing process observation produces a null process
in JSON. A stale heartbeat leaves activity unknown and retains its age.
A current busy heartbeat with at least 600 seconds of observed output
silence adds `busy_but_silent`. The flag is informational.

`fleet sessions` prints the rows. Add `--json` for the same data as JSON.
An identity mismatch appears at the top and returns exit code 3. In JSON
mode the notice goes to stderr. Unavailable identity or quota appears as
unknown. State, heartbeat, workflow, process, and quota ages have separate
clocks. The audit chain records registrations, removals, and identity
transitions using local labels.

### Fixture identity checks

Keep synthetic JSON files in the Fleet home's `identity-fixtures/`
directory. Use mode `0700` on the directory and `0600` on files.
Run `fleet identity check --account work FILE /profile/email` to compare
an enrolled expectation using a JSON pointer. Add `--record` to publish the
masked result to the Fleet home. `collectors/identity-from-json.sh FILE POINTER`
uses the file's basename as the account label and prints one result.
The collector reads the named private file and the existing expectation.
Fleet uses only its private state and fixtures for presence inputs.
