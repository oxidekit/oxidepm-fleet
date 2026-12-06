# Morning report

`fleet report` writes to standard output. Markdown and JSON render the same
claims. A claim identifies its evidence and evidence level, or says
`no evidence`.

```sh
fleet report --since 7d
fleet report --since 2026-12-05T00:00:00Z --format json
```

Use an RFC 3339 timestamp or a duration from `1h` through `30d`. The window
selects ledger moves, recorded merges, gate verdicts and route selections.
Lane states, holds, quota readings, active loops, pending decisions and host
health describe the latest available records. A stale host shows the age of
its last verified snapshot.

## Sources

The command reads existing lane, hold and audit records from the Fleet
database, account quota from `meters.json`, and host status from the
[collector cache](collector.md). Route counts use the audit history. Their
account labels come from the current Fleet configuration. A recorded verdict
can carry a merge recommendation. Actual recorded merges come from watcher
history. Passing verdicts under the automated-gate policy are labelled
`bot-proven`.

Additional inputs are optional private files in `$FLEET_HOME` (mode `0600`).
Fleet reads at most 256 KiB from each file.

| File | Source |
| --- | --- |
| `report-ledger.json` | Recorded JSON from `oxidepm ledger report NAME --since DURATION --format json`, with or without the CLI's `result` wrapper. Use a capture that covers the requested period to show its opening progress. Road changes show their versions, percentage changes, and recorded reasons. |
| `report-watch.json` | The [watch history format](reconciliation.md) used by `fleet watch`. Merge events within the window and active loops from the latest frame appear in the report. |
| `report-questions.json` | A recorded [View questions document](../contract/schemas/questions.schema.json) with open owner decisions and their recommended defaults. |
| `report-drain.json` | A recorded operator drain check for the local Fleet and enrolled peers. |

For a drain check supply a version, an observation time and expiry in Unix
seconds, and a label identifying the evidence. Use `draining` while work
is still being drained and `drained` after confirming it has stopped.

```json
{"schema":1,"state":"drained","observed_at":1796475585,"expires_at":1796475650,"evidence":"evening-check"}
```

A check is current for up to five minutes, subject to its expiry. Known
active work blocks a safe result. A recorded drain must be current and
supported by current lane observations and fresh, healthy enrolled peers
before the report shows a safe result. Missing or stale evidence leaves
safe shutdown unconfirmed. The report never initiates a drain or shutdown.

Audit evidence IDs identify a sequence or range, host IDs identify the
enrolled host and signed generation, and captured-file IDs include a
content digest prefix and record position. Keep the captures when the
report needs to be reproducible.
