# Merge train

Run `fleet train plan --fixture train.json` to plan work for a project from
recorded lane and branch state. The command prints JSON and records a merge
proposal in the local Fleet store when one is ready. Run
`fleet train show PROPOSAL_ID` to read a stored proposal.

## Planner queue

The fixture's `config` sets `applier_slots`, `batch_size`, and an `areas` map from
area names to repository-relative globs. For example, an area can cover
`crates/store/**` and `docs/storage/**`. Each plan gives a lane, its numeric
`roadmap_order`, relative `paths`, and a `phase` with a `kind` of `ready`,
`applying`, or `finished`. A finished plan also gives its `revision` in
`phase`. Include all active appliers for the project's areas.

Applying lanes use slots and lock every matching area. A path can lock
several areas. Fleet offers the available slots to eligible plans in roadmap
order, breaking ties by lane name. Each offer reserves its areas for the rest
of the calculation. A waiting row gives its reason, including a busy area,
an unmapped path, or full slots. An unmapped active plan blocks further offers.
Slot offers are advisory. Feed accepted offers back as applying lanes in the
next snapshot.

## Merge proposals

The `review` fixture names the project, integration ref and integration tip.
Its branch records give the lane, branch, tip, matching review ref and tip,
whether the worktree is clean, and any revision already on the integration
branch. A finished revision needs a matching branch and review tip, a clean
worktree and a stored `merge` verdict for the exact project, lane and
revision. Record the verdict with [the gate command](review-tiers.md).

Fleet groups eligible revisions in roadmap order. Batch evidence applies to
an exact integration tip and ordered member list. A failed batch is split
into two smaller contiguous batches. Each child needs its own evidence. A
failed single lane remains visible in the batch report. Fleet offers the
first passing batch in order and records the batch evidence, exact base, and
ordered branch, review ref, revision and gate evidence for every member.

Identical proposals reuse their stored identifier. A person checks the
current integration tip and member revisions before acting on a proposal.
Refresh the fixture and batch evidence after the integration tip changes.
The train reads fixture data and writes proposals to the local database.
A person performs all repository operations.

See the [train fixture](../crates/fleetd/tests/fixtures/train.json) for a sample
queue and batch history. Automatic publication is not enabled; a person pushes
verified changes directly.
