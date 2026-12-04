# Fleet watchers

Run `fleet watch --fixture history.json` to replay a recorded project
history. Each frame reports queue health, source evidence and conditions
that were raised or cleared. The final `active` list shows conditions still
present after the last frame. A replay reads the fixture and writes JSON to
standard output. Replaying the same file produces the same report.

## Planner backstop

Set `plans_per_slot` and `planner_idle_secs` in the fixture policy. The
backstop raises a shortage when the number of ready plans is below the
number of free slots times `plans_per_slot`. It raises a separate idle
alert when the interval since the last recorded planner run reaches
`planner_idle_secs`. If the fixture begins without a planner run, the
interval starts at the first frame. A queue refill or planner run clears
its corresponding condition. Each condition alerts again if it returns
after clearing.

## Merge loops

Record rejection and requeue events with a lane, branch and attempt label.
Use the same attempt label for a rejection and the requeue that follows
it. The watcher counts distinct attempts for the same lane and branch.
At `loop_attempts` it proposes a hold for that branch. A successful merge
clears that streak.

Merge and revert events carry a stable diff digest. Two complete merge and
revert cycles for the same digest propose a hold for the lane and branch
from the second cycle. The condition stays visible for the rest of the
recorded history. A hold proposal is advice for the operator.

## Source conflicts

Each lane can have four recorded sources. The View, dashboard and ledger
rows carry a lane state and optional revision. The Git row carries a branch
tip, whether the worktree is clean, and the integration observation for the
branch revision. A merged observation includes the merge commit present
on the integration branch. Use `unknown` when the fixture has no integration
result. Each source has a timestamp and may explicitly mark itself stale.

Fleet reports source ages, stale and missing records, dirty worktrees,
differences in reported states or revisions, and disagreements between
the lane's completion state and the integration result. Comparisons use
fresh observations. A record becomes stale when its age reaches
`stale_after_secs` or when the source marks it stale. When evidence ages
out, a conflict can clear because the latest observation no longer
supports it.

The [recorded history](../crates/fleetd/tests/fixtures/watchers.json)
shows the input format. View, Git, dashboard and ledger inputs in a replay
are fixture data. Any action on a conflict or hold proposal belongs to the
operator.
