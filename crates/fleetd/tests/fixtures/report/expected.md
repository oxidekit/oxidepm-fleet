# Fleet morning report

2026-11-28 13:00 UTC to 2026-12-05 13:00 UTC

## Ledger progress

- Road progress went from 40% at the start to 55% at 2026-12-05 12:59 UTC. (recorded `ledger:19869a021bbab4e5:summary`)
- Road v1 → v2 changed the progress baseline from 62% to 48% (Added packaging to the road). (recorded `ledger:19869a021bbab4e5:road-1`)
- compile moved from running with 2 steps recorded to done with 4 steps recorded. (recorded `ledger:19869a021bbab4e5:move-1`)
- packaging moved from absent to running with 1 step recorded. (recorded `ledger:19869a021bbab4e5:move-2`)

## Merges and gates

- compile in sample merged from lanes/compile at 2026-12-02 22:20 UTC. (recorded `watch:2b10903b6eec289d:2-event-1`)
- Gate verdict merge for sample/compile at draft (gate reference linux-checks). (bot-proven `audit:2`)

## Lanes by state

- compile is done. (recorded `lane:11:1796475580`)
- packaging is held. (recorded `lane:12:1796475580`)

## Holds

- Hold recorded for packaging (operator, no expiry recorded) — Waiting on the packaging window. (recorded `hold:c95bb8b8a28c8481`)

## Agent mix and quota

- runner had 2 recorded selections (current account team). (recorded `audit:4-5`)
- team 5h quota — 30.5% used (fresh, 10 seconds old). (recorded `meter:team:5h:1796475590`)
- team 7d quota — 81% used (stale, 600 seconds old). (recorded `meter:team:7d:1796475000`)

## Stuck lanes

- packaging is marked stuck, last output 510 seconds before observation. (recorded `lane:12:1796475580`)

## Merge loops

- Recorded 50 seconds ago. Rejection loop for packaging on lanes/packaging. (recorded `watch:2b10903b6eec289d:frame-3`)

## Hosts

- build is stale. Last verified snapshot is 900 seconds old. (signed peer `host:build:1`)
- test is fresh (40 seconds old), health healthy, Guard unknown, publication block on, 0 running, 0 waiting, 0 held, 0 surviving processes. (signed peer `host:test:1`)

## Owner decisions

- retain-fixtures recorded open — Retain the &lt;fixture&gt; archive? \[keep\]. Recommended default — Keep for one week. (recorded `questions:ab683f9b7aab3485:1`)

## Drain and shutdown

- Safe shutdown is unconfirmed. A current drain check and current host and lane records are required. (no evidence)
