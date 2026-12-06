# Collect peer health and error excerpts

Fleet polls the enrolled peers in `hosts.toml` through the same pinned,
read-only connection used by `fleet hosts pull`. Each peer has its own
collection state, so a failed request leaves other peers available. A later
round retries failed requests. Fleet accepts the same still-valid signed
generation on recovery and rejects an older or conflicting generation.

```sh
fleet hosts collect
fleet hosts collect --interval-seconds 30
fleet hosts collect --interval-seconds 30 --rounds 3
fleet hosts health
fleet hosts logs build
```

A collection round writes one JSON line with `hosts` and `alerts`. Use the
interval for continuous collection, or run the single-round command from an
existing scheduler. `hosts health` reads the cache without connecting. A peer
with no verified sample is `missing`. A failed request or expired export
makes a previously seen peer `stale`, with the original sample and its age in
seconds. The age comes from the signed publication time. Keep publication on
a separate schedule faster than the five-minute export lifetime.

## Readings and alerts

The peer's existing private `health.json` may include a `resources` object.
Fleet publishes the readings with the Guard state, publication block flag
and line count, and surviving process count. An omitted reading or limit is
unknown. This is an example of the optional resource fields.

```json
{
  "disks": {"scratch": {"available": 8126464000, "limit": 10737418240}},
  "load_milli": {"value": 1250, "limit": 8000},
  "ram_bytes": {"value": 3221225472, "limit": 2147483648},
  "swap_bytes": {"value": 0, "limit": 1073741824}
}
```

Disk available space and available RAM use minimums. One-minute load uses
thousandths and, like used swap, has a maximum. A crossing or increase in
the amount beyond a limit raises an alert. An unchanged condition stays
quiet across retries and restarts. An observed recovery lets a later crossing
raise a new alert. No alert is calculated from a failed pull. Alert records
contain typed condition fields and the signed sample generation. The local
JSON output can be consumed by a notification process.

## Error excerpts

A peer can put a bounded projection of its already-redacted OxidePM logs at
`$FLEET_HOME/log-excerpts.json`. The file is optional and must be private,
just like `health.json`. Each entry has a positive, increasing sequence
number, a level (`trace`, `debug`, `info`, `warn`, `error` or `fatal`), and
one excerpt of at most 512 bytes. Keep sequence numbers increasing across
rotations. Supply a rolling window of at most 128 entries in at most 64 KiB.

```json
{"schema":1,"entries":[{"seq":42,"level":"error","text":"fixture build failed"}]}
```

Fleet publishes up to 32 error or fatal entries alongside a digest covered by
the status signature. The collector checks the digest and stores up to 64
distinct excerpts per host in the private Fleet home. Its log view marks text
as untrusted and escapes controls, non-ASCII characters, and markup
delimiters. Health views, single-peer status pulls, and alerts omit the text.
Remove the optional input file to stop publishing new excerpts. Its absence
leaves previously collected excerpts available in the private cache.
