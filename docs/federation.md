# Federation status

Fleet reads an explicit host inventory from `$FLEET_HOME/hosts.toml`. It
contains the local name, approved peers, their pinned Ed25519 public keys
and their access paths. Fleet discovers no peers. Use a 0700 Fleet home and
0600 files owned by the account using them.

```toml
schema = 1
local = "coordinator"

[[peers]]
name = "build"
signing_key = "<64 lowercase hex digits from build>"

[peers.transport]
transport = "ssh"
access = "build-export"
jumps = ["first-hop", "second-hop"]
```

Use `jumps = []` for a direct connection. The access and jump names are
aliases in the private `ssh_config`. An inventory can also describe a
`mesh` transport with a numeric `address` such as `"192.0.2.10:9620"`.
Mesh transport is reserved for a later implementation.

## Prepare a snapshot

Run `fleet hosts init-key` as the owner on each host and exchange its
printed public key through a trusted channel. The Ed25519 signing key stays
in the originating Fleet home as `host-signing.key` with mode 0600. Keep the
signer and its state out of the export account's home. Enrol exactly one
key per peer. On rotation, remove the old pin, provision the new pin and
start a fresh snapshot sequence under the new key.

Run `fleet hosts publish` to prepare `export.json`. It reads the local
Fleet store and the following optional 0600 samples in the Fleet home.

- `health.json` contains `schema` (1), `observed_at` (Unix seconds),
  `health` (`healthy`, `degraded`, `down` or `unknown`),
  `push_blocked` (boolean or null) and `surviving_processes` (count).
  Samples are current for five minutes. A missing or stale sample gives
  unknown health, null push-block state and a zero placeholder count.
- `guard-status.json` is a local copy of Guard's public `status.v1.json`.
  Fleet uses its timestamp and age limit. Guard's `ok` maps to `open`,
  and `throttle` and `freeze` map to `held`. A missing or stale sample
  gives unknown state.

Lane counts summarize fresh observations. Presence rows carry configured
host, lane and participant labels with activity, identity result and
heartbeat time. Account and model fields are null in published snapshots.
Use public labels for the host and participant inventory. The export
contains no process details, free-form messages, logs, environment,
session identifiers or credentials.

The versioned payload binds the host name, issuance, five-minute expiry
and increasing generation. The signature covers the ASCII domain
`oxidepm-fleet-status-v1`, a NUL byte, and compact UTF-8 JSON for the typed
payload in schema field order. Keep the signing home's latest
`export.json` to preserve the generation. If the clock moves backward,
publication waits for it to catch up.

## Owner setup for SSH

1. Approve the inventory, jump chain, host key pins, Fleet signing key pins
   and snapshot cadence. Provision a dedicated export account with no
   access to the signer, daemon socket, mailbox or other Fleet state. Give
   it a 0700 export home and deploy only the signed `export.json` with
   mode 0600, replacing the snapshot atomically. Renew it before expiry.
2. Configure a dedicated OpenSSH key for the export account with
   `restrict,command="..."` pointing to an administrator-owned wrapper.
   Set a fixed working directory and minimal environment. Leave
   `SSH_ORIGINAL_COMMAND` available to Fleet so it can refuse command and
   subsystem requests. Ignore stdin and call an absolute Fleet binary
   with exactly `fleet export`, using `FLEET_HOME` for the export home.
   Deny PTYs, user startup commands, agent and port forwarding, and file
   transfer on the export account. Verify the effective account policy.
3. In the puller's Fleet home, create the dedicated 0600 `ssh_config`
   and `known_hosts` files. Use a Fleet home path built from ASCII letters,
   digits, slashes, periods, underscores and hyphens. Configure explicit
   identities, pinned
   known-hosts files and batch mode for every jump as well as the
   destination. Keep jump forwarding scoped to the next approved hop.
   Keep the configuration free of unrelated includes, proxy commands
   and connection sharing.
4. Use `fleet hosts list` to inspect the configured inventory. Use
   `fleet hosts pull build` for one verified status pull. It sends no
   remote command and checks the pinned payload signature, host and
   expiry. The absolute expiry remains the same if a snapshot is
   fetched again. Scheduled polling and a last-good cache are outside
   this command.

`fleet export` reads the prepared file without reading the signing key,
opening the Fleet database or parsing stdin. Its standard output is one
bounded JSON envelope. The local fixture uses a stand-in for SSH and a
separate export home. Effective SSH policy and deployment require owner
verification.
