# Fleet threat model

Fleet runs as a standalone Linux process. The operator controls its private
state, the local OxidePM approval socket, the executable search path and peer
enrollment. A dedicated peer export account serves a prepared status snapshot.
The signing key stays in the producer's private Fleet home. The local dashboard
binds to loopback, authenticates each request and serves read-only views.

Treat peer text, log excerpts, copied bundles and recorded observations as
inputs across a trust boundary. The status signature binds a snapshot to an
enrolled key and a time window. A hand-off offer carries a separate signature
and can acquire only the rights approved through the local operator path.
Fleet has one SSH invocation for pulling a prepared export. Its argument list
ends at the configured destination alias.

## Threats and regression tests

| Threat | Control | Named tests |
| --- | --- | --- |
| A peer message is mistaken for command text or approval | A typed mailbox body stays untrusted through delivery and display. Recipient checks, rate limits and loop pauses bound delivery. Human approval is bound to the offer digest on the local approval socket. | `mailbox_has_no_execution_or_approval_entry_points`, `test_mailbox_text_and_agent_socket_cannot_grant`, `sender_rate_limit_refuses_and_audits_then_refills`, `unordered_pair_pauses_and_resume_releases_deferred_messages` |
| An unpinned host, or an enrolled host acting outside its scope, sends an export or offer | Status verification checks the pinned key, the named host and expiry. Offer verification also checks the destination and configured rights, paths and branches. The export command accepts only its fixed invocation. | `export_signatures_bind_fresh_status_to_the_enrolled_host`, `verifies_only_the_enrolled_host_time_and_scope`, `forced_export_rejects_arguments_and_ssh_commands` |
| Old status, an old grant or a duplicate offer is replayed | Status has an absolute expiry and the collector checks it against the last accepted generation. Offer nonces persist through restarts. Grant lookup rechecks expiry, policy and revocation. | `collector_rejects_changed_excerpts_and_older_records_and_bounds_history`, `test_mailbox_receipt_confirmation_replay_and_revocation`, `pending_expired_and_revoked_offers_cannot_be_granted` |
| A signing or web key is exposed through a file or view | Private files require the expected ownership and mode. The export serves a prepared snapshot and the dashboard requires the web key in an authorization header. | `key_creation_is_stable_and_refuses_unsafe_modes`, `listener_refuses_an_unsafe_key_file`, `listener_guards_documents_and_assets`, `forced_export_rejects_arguments_and_ssh_commands` |
| Terminal controls, markup or instruction text changes how a log or message is read | Mailbox rendering removes terminal controls and labels the body untrusted. The log cache escapes controls and markup. Alerts carry typed fields and the web renders text as data. | `mailbox_corpus_uses_the_untrusted_renderer_on_a_terminal`, `collector_recovers_without_repeating_alerts_or_exposing_log_text`, `thread_view_serves_an_escaped_snapshot_and_the_same_json_events` |
| Credentials or private metadata reach Fleet outputs | Detectable credentials are rejected in mailbox bodies and excluded from peer log exports. The bundle receipt and audit carry bounded identifiers and a digest. The canary tests cover retained state, stdout and stderr, signed exports, collector logs and alerts, report formats and the loopback dashboard. | `test_environment_and_log_canaries_stay_out_of_peer_and_local_outputs`, `test_mailbox_canary_is_rejected_before_storage_or_rendering`, `bundle_metadata_stays_out_of_receipts_and_fleet_state`, `mismatch_returns_three_and_private_values_stay_out_of_every_view` |
| An unconfirmed or stale hold blocks a project or account | Changing a hold requires an exact local terminal confirmation before invoking OxidePM. The route observes typed sources and expiration. A hold clears sticky selection when it takes effect. | `test_set_requires_tty_and_exact_confirmation`, `test_failure_is_clean_and_records_no_action`, `an_observed_hold_marks_waiting_clears_sticky_once_and_expires`, `holds_use_known_sources_and_clean_bounded_text` |
| A bundle changes during transfer or falls outside receiver policy | The receiver checks the copied bytes against the sidecar, imports them into a disposable repository, and checks the branch, base, every introduced commit and frozen paths. The owner controls publication. | `refuses_copied_bytes_that_do_not_match_the_sidecar`, `refuses_a_bundle_from_a_different_base`, `checks_the_author_of_every_new_commit`, `refuses_a_frozen_change_even_if_a_later_commit_reverts_it`, `bundle_commands_cannot_publish_refs` |
| Cached or future state appears current | The collector marks the last good status stale on a failed pull and reports its age. The dashboard marks expired observations stale and future or missing observations unknown. | `collector_recovers_without_repeating_alerts_or_exposing_log_text`, `html_and_json_render_recorded_data_without_writing_the_store`, `reconciliation_reports_opposite_completion_conflicts_and_source_ages` |
| The morning report claims a result without evidence | Markdown and JSON share one claim model. Claims carry an evidence ID and level or say “no evidence.” A shutdown claim also needs current lane and host observations and drain proof. | `fixture_week_matches_markdown_and_json_goldens`, `drain_needs_current_evidence_and_active_work_blocks_shutdown`, `report_cli_renders_both_formats_without_creating_state` |
| Source changes introduce Git publication, tag creation or remote execution | The local security job scans product source for prohibited calls. The fake SSH fixture checks the approved export argument list. | `test_forbidden_calls_are_rejected_across_the_workspace`, `pull_uses_only_the_configured_ssh_route_and_verifies_output` |
| Adapter packaging introduces a filesystem or network grant | Fleet currently has zero adapter grants. The source gate fails on the first adapter manifest. Packaging requires an approved grant and tests that pin the exact allowed paths and network access. | `test_standalone_fleet_has_no_adapter_manifest` |

## Accepted risks pending owner sign-off

- **Accepted risk, needs owner sign-off.** An enrolled or compromised host can
  sign misleading observations. Verify consequential claims against an
  independent source before acting.
- **Accepted risk, needs owner sign-off.** A stolen signing key can speak for a
  peer until the receiver changes the pin. A stolen web key can read local web
  views until it is replaced. A process using the operator's UID can also read
  private Fleet state and imitate terminal input. Entrust key custody,
  revocation and account separation to the deployment operator.
- **Accepted risk, needs owner sign-off.** An authorized local operator can
  impose a hold. Availability depends on operator policy and timely expiry
  or release.
- **Accepted risk, needs owner sign-off.** A bundle carries commit metadata and
  file history. The sidecar establishes byte integrity and Git author metadata
  is self-reported. Independently confirm the sender and inspect the contents
  before publication.
- **Accepted risk, needs owner sign-off.** Secret detection recognizes known
  formats. An opaque secret can look like ordinary text. The dashboard also
  serves operator-supplied recorded files, so the operator must keep these
  files and upstream collection inputs free of credentials.
- **Accepted risk, needs owner sign-off.** The local checks use synthetic peers.
  Effective SSH restrictions, identity enrollment and the operator's local
  approval policy need verification on any deployment.

## Dependency and source checks

The security job in `.github/workflows/checks.yml` runs on every push and pull request. Run
`ci/security-gates.sh` and `python3 tests/security/source_gate_test.py` to
check the source restrictions. The scanner catches named calls and the
fixture checks the real CLI argument boundary.

The workspace gate uses cargo-deny with the project policy when available.
Its offline fallback lists duplicate dependencies and declared licenses for
both Linux architectures. The fallback leaves advisory and policy decisions
open until cargo-deny can run.
