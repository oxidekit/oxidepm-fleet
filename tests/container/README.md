# Two-host Fleet container proof

Run this harness on Linux with a local Docker socket, Docker Compose, GNU
`strip`, Python 3.11 or newer and the Fleet Rust toolchain. The Ubuntu 26.04
test image installs OpenSSH, Git and Python from Ubuntu's package repository.
The nodes run on a private Docker network without published ports.

Set `CARGO_TARGET_DIR` to a dedicated build directory for this checkout and
`FLEET_PROOF_HOME` to an existing owner-only directory on the local build disk.
Set `OXIDEPM_CORE_TARGET_DIR` to the dedicated core build directory containing
an OxidePM 0.5.0 or later release source build. The harness copies `oxidepm`,
`oxidepmd`, and `oxidepm-sandbox` from that target's `debug` directory.
For example, a checkout at `v0.5.0` or a newer release tag can build from a
source archive without switching branches. Use a build with a glibc version
supported by the test image.

```sh
core_source=$(mktemp -d "$FLEET_PROOF_HOME/core.XXXXXXXX")
git -C ../oxidepm archive v0.5.0 | tar -x -C "$core_source"
CARGO_TARGET_DIR="$OXIDEPM_CORE_TARGET_DIR" CARGO_BUILD_JOBS=8 CARGO_INCREMENTAL=0 \
    cargo build --offline --locked --manifest-path "$core_source/Cargo.toml" \
    -p oxidepm -p oxidepmd -p oxidepm-sandbox
make container-proof
```

The Make target builds Fleet from the current worktree with the committed lockfile
and cached dependencies. Each run creates two fresh node homes, generates an
SSH client and host key for each node, and pins both the SSH and Fleet public
keys. A dedicated export account serves only a prepared signed snapshot. The
harness removes its own containers, network, runtime homes and tagged image.

| Scenario | Observation |
| --- | --- |
| Signed status and presence | Each node verifies the other's signed snapshot over OpenSSH. The snapshot carries the synthetic heartbeat and omits account and model labels. |
| Remote command refusal | Both export accounts reject an explicit SSH command and cannot read the local signing keys. |
| Stale peer and recovery | Stopping one container leaves its last good status stale. Restarting it and collecting a new generation makes it fresh. |
| Signed hand-off acceptance | The receiver uses the local OxidePM approval socket and terminal confirmations to consume the digest-bound approval and record the requested scope. |
| Signed hand-off expiry | The receiver refuses a signed offer after its expiry. |
| Signed hand-off revocation | The receiver revokes a grant and refuses further use or reimport. |
| Bundle verification without publication | The receiver verifies a copied bundle and its digest. Both repositories keep the same refs, configuration and clean worktrees. |
| Mailbox thread with manual hand-in | The harness forwards the displayed message text and reply through local mailbox commands with the same thread ID. The receiver marks the text untrusted, strips terminal controls, acknowledges delivery and creates no approval. |
| Hold visibility | A hold parks an app in the real supervisor. Fleet imports its status and displays the reason locally. A lane document projected from that status contributes a held count to the signed peer view. |
| Recipe commands | The harness runs each `run=` block of `docs/recipes/two-machine-fleet.md` on the named node, in page order. A nonzero exit or missing expected text fails the scenario. The manifest lists each block's result, the SHA-256 of its output, the page digest and the blocks marked `not-run` with their reasons. |
| Omarchy plugin | not run: Omarchy plugin not built |

The recipe page marks every fenced block with `# example: NAME run=a`, `run=b`
or `run=both`, or with `# example: NAME not-run: REASON`. An optional
`# expect: TEXT` line names output the command must print, and an optional
`# confirm: WORD` line is typed at the terminal prompt that the command shows.
The extractor in `recipe.py` rejects an unmarked block, an unknown marker word,
a duplicate name and a `run=` block with no command. Its offline test is
`scripts/recipe_test.py`. After each block on one node, the harness copies new
files in the transfer directory to the other node, which stands in for the
approved copy route that the page tells a reader to use. After a block that
publishes status, it stages the signed file in the export account, which needs
administrator rights on a real host.

The harness copies offer files, bundle files and mailbox text through the
local test driver. OpenSSH carries signed status only. Lane import uses the
document input and the real core status command. Live View API access requires
a read-only endpoint or credential.

The command prints the result and proof level for each scenario and exits
nonzero on a setup, scenario or cleanup failure. Each run stores a plain JSON
manifest per scenario in a new directory under `$FLEET_PROOF_HOME/evidence`.
The manifests list SHA-256 digests for the observations kept beside them.
Runtime private keys stay in the disposable node homes.
