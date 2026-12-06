# Fleet documentation

Pages in `docs/`, then the use-case pages in `docs/recipes/`.

- [bundle-handoff.md](bundle-handoff.md): carry committed work between hosts in a Git bundle and verify it without publishing.
- [collector.md](collector.md): poll enrolled peers for health and bounded error excerpts.
- [data-model.md](data-model.md): the local record types and the audit chain.
- [federation.md](federation.md): signed status snapshots, peer enrolment and the SSH export account.
- [handoff-threat-model.md](handoff-threat-model.md): scoped hand-offs, their rights and their trust boundaries.
- [holds.md](holds.md): hold an app, view holds and their effect on routing.
- [mailbox.md](mailbox.md): the local mailbox, its limits and lane checks.
- [merge-train.md](merge-train.md): plan applier slots and local merge proposals.
- [morning-report.md](morning-report.md): the evidence-backed morning report and its inputs.
- [presence.md](presence.md): participants, heartbeats, meters and the session registry.
- [reconciliation.md](reconciliation.md): replay a recorded history and show how conditions change.
- [review-tiers.md](review-tiers.md): classify a diff and record gate evidence for its tier.
- [router.md](router.md): choose an agent from a project's accounts, holds and quota.
- [threads.md](threads.md): mailbox threads, inbox files and relay requests.
- [threat-model.md](threat-model.md): trust boundaries, regression tests and accepted risks.
- [view-api-usage.md](view-api-usage.md): import lane observations from the web adapter.
- [web.md](web.md): the read-only local dashboard.
- [recipes/two-machine-fleet.md](recipes/two-machine-fleet.md): run a fleet of agents across two machines, with every command run by the container proof.
