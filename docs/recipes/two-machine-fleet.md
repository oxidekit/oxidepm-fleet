# Run a fleet of agents across two machines

This page sets up Fleet on two Linux hosts that each run their own OxidePM.
Four rules hold at every step:

- Linux only. Fleet supports x86_64 and aarch64 Linux with glibc.
- No remote commands by default. The hosts exchange signed status documents.
  The export account refuses every SSH command.
- No credentials move between hosts. Hosts share labels, public keys and
  signed documents. Account and model labels stay out of published status.
- Nothing pushes on its own. A verified bundle waits for its owner to publish
  it.

The hosts are called `alpha` and `beta`. Each host uses its own name as its
host label, and `$(hostname)` supplies it in the examples. Commands marked for
`alpha` run there, commands marked for `beta` run there, and the rest run on
both. Step titles name the host.

## How to read the examples

Every block starts with an `example` marker. A block marked `run=a`, `run=b`
or `run=both` is run by the [container proof](../../tests/container/README.md)
on `alpha`, `beta` or both, in page order. An `expect` line names text the
output must contain. A `confirm` line is the word typed at the terminal prompt
that the command shows. A block marked `not-run` is shown and never executed,
and gives its reason. The last section lists them again.

Each step names the proof behind its rule, using the words of the container
proof:

- **container-tested**: a two-host container scenario exercises the rule.
- **fixture-tested**: a test drives the real command against fixtures.
- **unit-tested**: a test covers the library code.
- **live-verified**: an operator has watched the step on real hosts. This is
  still to do for every step.

The page's own commands also run in the container. That shows each command
exists, exits cleanly and prints the expected text. It does not upgrade the
proof of the rule behind it.

The examples read two paths from the environment. Set `TRANSFER` to a
directory with mode 0700, owned by the Fleet user, where files wait for a copy
to the other host. Set `REPO` to a local checkout. Fleet reads its state from
`$FLEET_HOME`, a directory with mode 0700 that holds files with mode 0600.

Files cross hosts by an explicit hand-in. Where a step writes a file to
`$TRANSFER`, copy it to the same place on the other host through a route you
approve, keeping the file name. The container proof copies each new file in
`$TRANSFER` through its test driver after the block that wrote it. OpenSSH
carries only the signed status in this proof.

## 1. Install on both hosts

Fleet needs OxidePM 0.5.0 or later with its daemon running. Install it as its
own documentation describes, then build and install Fleet.

```sh
# example: build-fleet not-run: needs a network for the first build and a source checkout of Fleet
cargo build --release --locked -p fleet -p fleetd
install -m 0755 target/release/fleet target/release/fleetd "$HOME/.local/bin/"
```

Rule: Fleet is a separate program. It uses OxidePM only through its commands
and its local approval socket.

```sh
# example: versions run=both
# expect: oxidepm
# expect: fleet
oxidepm --version
fleet --version
```

```sh
# example: private-home run=both
# expect: drwx------
install -d -m 0700 "$FLEET_HOME"
ls -ld "$FLEET_HOME"
```

Rule: Fleet refuses a signing key file that other accounts can read or write.

Proof: container-tested for the versions in the proof image. The refusal of
unsafe key file modes is unit-tested.

## 2. Configure agents and accounts (both hosts)

Participants name who may report activity from this host. Accounts and agents
are labels only. No credential belongs in any of these files. See
[presence](../presence.md) and [routing](../router.md).

```sh
# example: participants run=both
umask 077
cat > "$FLEET_HOME/participants.json" <<EOF
{"schema": 1, "participants": [{"id": {"host": "$(hostname)", "lane": "worker", "participant": "$(hostname)-runner"}, "cadence": "automated", "account": "$(hostname)-account"}]}
EOF
```

```sh
# example: routing-config run=both
umask 077
cat > "$FLEET_HOME/fleet.toml" <<'EOF'
[[account]]
label = "work-slot"
owner = "operator"

[[agent]]
id = "fast"
vendor = "example"
cli = "runner"
model = "small"
capabilities = ["rust", "docs"]
cost_class = "low"
account = "work-slot"

[[project]]
name = "sample"
owner = "operator"
allowed_agents = ["fast"]
EOF
```

```sh
# example: route-explained run=both
# expect: selected
fleet route --project sample --capability rust --cost-max mid --explain
```

Rule: a project can use only accounts that its configured owner owns, and
Fleet checks this when it loads the file.

Proof: fixture-tested and unit-tested.

## 3. Set the review-tier policy (alpha)

The default policy uses automated gates for both tiers. This project asks for
one independent check on every change. See [project gates](../review-tiers.md).

```sh
# example: tier-policy run=a
umask 077
install -d -m 0700 "$FLEET_HOME/policies"
cat > "$FLEET_HOME/policies/sample.toml" <<'EOF'
all_high = true
high_required = "one-review"
EOF
```

```sh
# example: tier-assess run=a
# expect: one-review
umask 077
cat > "$FLEET_HOME/diff.json" <<'EOF'
{"key": {"project": "sample", "lane": "docs", "revision": "draft"}, "author": "owner", "public": false, "added": 40, "removed": 10, "paths": ["docs/setup.md"]}
EOF
fleet gate assess --fixture "$FLEET_HOME/diff.json" --json
```

```sh
# example: tier-verdict run=a
# expect: Merge, check 1
fleet gate verdict --project sample --lane docs --revision draft \
  --evidence local-checks-1 --checks-passed --checker second-check --verdict merge
fleet gate show --project sample --lane docs --revision draft
```

Rule: a change is closed only when the recorded checks match its tier, and a
checker is never the author.

Proof: fixture-tested and unit-tested. The container runs the commands only.

## 4. Hold an app (alpha)

A hold parks future launches of an app. It does not stop a process that is
already running. See [holds](../holds.md).

```sh
# example: hold-start run=a
# expect: Started sample-worker
oxidepm start /usr/bin/sleep --name sample-worker --mode cmd --cwd "$HOME" -- 600
```

```sh
# example: hold-set run=a
# expect: Hold set for sample-worker
# confirm: yes
fleet hold set sample-worker --reason "Planned maintenance" --for 2m
```

```sh
# example: hold-effect run=a
# expect: Planned maintenance
oxidepm stop sample-worker
oxidepm restart sample-worker
for _ in $(seq 50); do
  oxidepm status --json | grep -q '"state": "waiting"' && break
  sleep 0.2
done
fleet hold list
```

```sh
# example: hold-lift run=a
# expect: Hold cleared for sample-worker
# confirm: yes
fleet hold lift sample-worker
```

Rule: Fleet changes a hold only after the person at the terminal types the
exact word. It shows the arguments first and records nothing if OxidePM
refuses.

Proof: container-tested. The hold parks the app in OxidePM's own supervisor,
and the signed peer status carries the held count without the reason.

## 5. Presence and the mailbox

A heartbeat tells the host that a participant is active. An automated
heartbeat expires after 60 seconds, so publish one shortly before you publish
status in the next step. See [presence](../presence.md) and [mailbox](../mailbox.md).

```sh
# example: presence run=both
# expect: runner
fleet beat --host "$(hostname)" --lane worker --participant "$(hostname)-runner" --state busy
fleetd --once
fleet sessions
```

Rule: Fleet writes a heartbeat only for a registered participant, and a
missing or old heartbeat shows as unknown activity.

Proof: container-tested for the heartbeat in signed peer status. The
registered-participant check and the session rows are fixture-tested and
unit-tested.

A message is data and never an approval. On `alpha`, write the text to the
transfer directory and send it. The first message between two labels starts a
thread, and the command prints its identifier. Later messages between the same
two labels join that thread.

```sh
# example: mailbox-send run=a
# expect: [untrusted]
umask 077
printf 'Please check the sample change.' > "$TRANSFER/note.txt"
fleet msg send --from alpha-runner --to docs --kind request \
  --text-file "$TRANSFER/note.txt" > "$TRANSFER/note-thread.txt"
fleet thread show "$(cat "$TRANSFER/note-thread.txt")"
```

Copy `note.txt` and `note-thread.txt` to `beta`. This is the explicit
hand-in, because Fleet's relay adapter is not wired yet. On `beta`, send the
same text on the same thread, read it, acknowledge it and answer.

```sh
# example: mailbox-hand-in run=b
# expect: [untrusted]
umask 077
thread=$(cat "$TRANSFER/note-thread.txt")
message=$(fleet msg send --from alpha-runner --to docs --kind request \
  --thread "$thread" --text-file "$TRANSFER/note.txt")
fleet inbox docs
fleet msg ack "$message" --by docs
fleet msg send --from beta-runner --to docs --kind answer --thread "$thread" \
  --text 'Checked as text.'
fleet thread show "$thread"
```

Rule: Fleet strips terminal controls, marks every body untrusted and gives
messages no path to an approval.

Proof: container-tested. The container proof passes the text by hand-in and
checks that the receiver's approval list does not change.

## 6. Federation (both hosts)

Each host signs a status snapshot. The other host pulls it over SSH and
checks the signature against a pinned key. See [federation](../federation.md).
Key generation is shown for the reader. The proof creates its own keys.

```sh
# example: ssh-key not-run: key generation is shown for the reader, and the proof creates its own throwaway keys
ssh-keygen -q -t ed25519 -N '' -f "$FLEET_HOME/peer-id"
```

```sh
# example: signing-key run=both
fleet hosts init-key
```

Rule: the signing key is created once and kept in the owner's Fleet home with
mode 0600. Only the public key is printed and shared.

Exchange each public key through a channel you trust. Enrol exactly one key
for each peer in `$FLEET_HOME/hosts.toml`, with the SSH alias for the peer's
export account.

```toml
# example: peer-inventory not-run: the public keys and aliases belong to the reader's own hosts
schema = 1
local = "alpha"

[[peers]]
name = "beta"
signing_key = "<64 lowercase hex digits printed by beta>"

[peers.transport]
transport = "ssh"
access = "beta-export"
jumps = []
```

Ask the administrator of each host to create a dedicated export account. Its
only login key is restricted to a fixed command that serves the prepared
snapshot.

```sh
# example: export-account not-run: needs administrator rights on each host
# in ~fleet-export/.ssh/authorized_keys, one line, with the puller's public key:
restrict,command="/usr/local/libexec/fleet-export" ssh-ed25519 AAAA... puller

# /usr/local/libexec/fleet-export:
#!/bin/sh
cd /srv/fleet-export
FLEET_HOME=/srv/fleet-export exec /usr/local/bin/fleet export </dev/null
```

Rule: the export account has no access to the signing key, the daemon socket
or the mailbox. It serves one signed file.

```sh
# example: peer-list run=both
# expect: ssh
fleet hosts list
```

```sh
# example: publish run=both
# expect: Published generation
fleet hosts publish
```

Publishing prepares `export.json` in the Fleet home. An administrator copies
it into the export account. The container proof stages the file the same way.

```sh
# example: deploy-snapshot not-run: copying into the export account's home needs administrator rights
install -m 0600 -o fleet-export "$FLEET_HOME/export.json" /srv/fleet-export/export.json
```

```sh
# example: pull-beta run=a
# expect: beta
fleet hosts pull beta
```

```sh
# example: pull-alpha run=b
# expect: alpha
fleet hosts pull alpha
```

Rule: a pull checks the pinned key, the host name and the expiry, and
prints nothing it cannot verify. The snapshot carries heartbeat labels but
no account or model labels.

The same forced command refuses an explicit SSH command.

```sh
# example: remote-command-refused run=a
# expect: accepts no arguments
ssh -F "$FLEET_HOME/ssh_config" -nT beta-export 'printf unexpected' 2>&1 || true
```

Rule: there is no remote command path.

```sh
# example: collect run=a
# expect: fresh
fleet hosts collect
fleet hosts health
```

Rule: when a pull fails, Fleet keeps the last good status, marks it stale and
shows its age.

Proof: container-tested for signed status, presence, refusal of an explicit
command, and stale and recovered peers.

## 7. Hand off work with limited rights

A hand-off grants named rights for one task on the receiving host. It carries
no authority to run commands, publish refs, copy credentials or change
OxidePM policy. See [hand-offs](../handoff-threat-model.md).

On `beta`, set the upper bounds for what `alpha` may ask.

```sh
# example: handoff-policy run=b
umask 077
cat > "$FLEET_HOME/handoff-policy.toml" <<'EOF'
schema = 1
inbox = "operator"

[[peers]]
host = "alpha"
rights = ["read-status"]
paths = []
branches = []
EOF
```

On `alpha`, sign an offer and save it in the transfer directory.

```sh
# example: handoff-offer run=a
# expect: read-status
umask 077
fleet handoff offer status-check --to beta --right read-status --expires-in 300 \
  | tee "$TRANSFER/status-offer.json"
```

Copy `status-offer.json` to `beta`. On `beta`, import it and ask for a decision
in OxidePM's approval inbox.

```sh
# example: handoff-receive run=b
# expect: Approval
umask 077
fleet handoff receive "$TRANSFER/status-offer.json" > "$TMPDIR/status-nonce"
fleet handoff request "$(cat "$TMPDIR/status-nonce")" | tee "$TMPDIR/status-request"
```

The person deciding approves the bound request at the terminal.

```sh
# example: handoff-approve run=b
# expect: approved
# confirm: approve
approval=$(sed -n 's/^Approval //p' "$TMPDIR/status-request")
oxidepm approvals show "$approval"
oxidepm approvals approve "$approval"
```

```sh
# example: handoff-accept run=b
# expect: granted
# confirm: accept
fleet handoff accept "$(cat "$TMPDIR/status-nonce")"
```

```sh
# example: handoff-grant run=b
# expect: read-status
fleet handoff grant "$(cat "$TMPDIR/status-nonce")"
```

Rule: a grant exists only after a local human decision, bound to the digest
of the offer, and a signed offer past its expiry is refused.

The receiver can revoke the grant. Later use is refused.

```sh
# example: handoff-revoke run=b
# expect: revoked
# confirm: revoke
fleet handoff revoke "$(cat "$TMPDIR/status-nonce")"
```

```sh
# example: handoff-after-revoke run=b
# expect: hand-off
fleet handoff grant "$(cat "$TMPDIR/status-nonce")" 2>&1 || true
```

Rule: revocation acts on the receiver's records and holds across restarts.

Proof: container-tested for acceptance, expiry and revocation. A hand-off
that grants work in a branch is unit-tested and fixture-tested, and has no
container scenario.

## 8. Hand off committed work as a verified bundle

A bundle carries committed work between hosts. See [bundles](../bundle-handoff.md).
Both hosts hold a repository at `$REPO` with a `work` branch. On `alpha`, the
branch has new commits on top of the common base.

```sh
# example: bundle-create run=a
# expect: created
umask 077
base=$(git -C "$REPO" rev-list --max-parents=0 refs/heads/work)
fleet handoff bundle create --peer beta --repo "$REPO" --base "$base" \
  --branch refs/heads/work --out "$TRANSFER/change.bundle"
ls "$TRANSFER"/change.bundle*
```

Copy `change.bundle` and `change.bundle.sha256` to `beta`, keeping the names.
On `beta`, state the policy the bundle must meet. The author address and date
window below belong to the sample commits. Use your own.

```sh
# example: bundle-verify run=b
# expect: verified, ready for the owner to push
base=$(git -C "$REPO" rev-list --max-parents=0 refs/heads/work)
fleet handoff bundle verify --peer alpha --repo "$REPO" --base "$base" \
  --branch refs/heads/work --author fixture@example.test \
  --date-min 2026-01-01T00:00:00Z --date-max 2026-01-31T23:59:59Z \
  --max-bytes 100000 --max-lines 10 --frozen 'policy/**' "$TRANSFER/change.bundle"
```

```sh
# example: bundle-unpublished run=b
# expect: no remotes
test -z "$(git -C "$REPO" remote)" && echo "no remotes are configured"
git -C "$REPO" status --porcelain
```

Rule: Fleet checks the copied bytes against the sidecar digest, the base, the
branch, the author and date of every new commit, the size limits and the
frozen paths, in a disposable repository. It never publishes. Compare the
printed head and digest with the source, inspect the changes, and push as the
owner.

Proof: container-tested.

## 9. Read the morning report (alpha)

The report renders Markdown and JSON from the same claims. Each claim names
its evidence or says `no evidence`. See [the morning report](../morning-report.md).

```sh
# example: report-markdown run=a
# expect: Fleet morning report
fleet report --since 1d
```

```sh
# example: report-json run=a
# expect: "sections"
fleet report --since 1d --format json
```

Rule: the report never claims a result without evidence, and never starts a
drain or a shutdown.

Proof: unit-tested and fixture-tested with a recorded week of inputs. The
container proof runs the command against live records.

## What is not proven

- The mailbox crosses hosts by explicit hand-in. The relay adapter is not
  wired, so no message travels between hosts on its own.
- No live View API source was used. Lane state in the proof comes from a lane
  document built from the real OxidePM daemon's status.
- The Omarchy plugin is not covered. It is not built yet.
- No real hosts were used. The proof runs two containers on a private network
  with throwaway keys and synthetic labels. Nothing here has been verified on
  real hosts yet.
- Some blocks are shown and never run: building Fleet, key generation, the
  peer inventory with real keys, the export account setup and the snapshot
  copy into that account. They need a network or administrator rights.
- The accepted risks in the [threat model](../threat-model.md) still apply.
  An enrolled or compromised host can sign misleading observations. A stolen
  signing key speaks for its host until the receiver changes the pin, and any
  process with the operator's user ID can read private Fleet state and imitate
  terminal input. An authorized operator can impose a hold. A bundle carries
  commit metadata, and Git author fields are self-reported. Secret detection
  knows only some formats. Effective SSH restrictions, key enrolment and the
  approval policy need checking on every real deployment.
