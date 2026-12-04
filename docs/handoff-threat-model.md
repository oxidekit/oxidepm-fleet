# Scoped Fleet hand-offs

A hand-off proposes specific rights for one task on one host. Fleet
recognizes `read-status`, `deliver-message` and `work-in-own-branch`.
A grant is a record of the approved scope. It carries no authority to run
remote commands, publish refs, copy credentials or change OxidePM policy.

## Configure a receiver

The receiver's owner configures the upper bounds in a private 0600
`$FLEET_HOME/handoff-policy.toml` file. An absent policy or peer grants
nothing. The same peer must have an enrolled public signing key in
`hosts.toml`.

```toml
schema = 1
inbox = "operator"

[[peers]]
host = "build"
rights = ["read-status", "work-in-own-branch"]
paths = ["crates/app"]
branches = ["fleet/desk-work"]
```

Paths are repository-relative names and branches are local branch names.
Roots match by path components. In the example, `crates/app/tests`
falls within `crates/app`. Use a branch namespace reserved for the
receiver's own work. Work grants require both path and branch scope.
Configuration sets a ceiling. A separate decision is required for
each offer.

## Make and decide an offer

- On the sending host, use `fleet handoff offer build-app --to desk
  --right work-in-own-branch --path crates/app --branch fleet/desk-work/build-app
  --expires-in 600` and save its output as an offer file. Fleet keeps the
  issued envelope in its local outbox. Expiry is at most one hour.
- Transfer the offer file through a separately approved route. For a
  local example use two private Fleet homes and a copied file.
  Run `fleet handoff receive offer.json` on the receiver. Fleet verifies
  the peer signature, recipient, scope and expiry, then records the
  offer and delivers it to the configured mailbox as a `handoff-offer`.
  Use the returned nonce in the following commands.
- Run `fleet handoff request NONCE` on the receiver. Compare the
  displayed task, hosts, rights, scope, expiry and digest. Inspect the
  bound request using `oxidepm approvals show APPROVAL_ID`. The person
  deciding runs `oxidepm approvals approve APPROVAL_ID` from a
  terminal and confirms the decision there.
- Run `fleet handoff accept NONCE` from a terminal and type `accept`.
  Fleet rechecks the envelope and current policy after confirmation,
  then claims the bound approval before recording the grant. Use
  `fleet handoff grant NONCE` to inspect a current grant and
  `fleet handoff revoke NONCE` to revoke it at the receiver.

## Trust boundaries

The signature covers the ASCII domain `oxidepm-fleet-handoff-v1`, a
NUL byte and compact UTF-8 JSON for the issued-at time and the typed
hand-off. It binds the host pair, scope, rights, nonce and deadlines.
Fleet uses a separate signature domain for status. A relay handles
the envelope as inert data. Mailbox text and acknowledgments carry no
approval authority. Issuance and expiry rely on the hosts' system clocks.

The receiver remembers the nonce across restarts, including after
revocation and expiry. It checks the original envelope and current
policy on grant lookup. Store updates and Fleet audit records commit
together. The sender audits issuance. The receiver audits import,
approval request, grant and revocation. Audit records use the nonce,
peer label and digest. The approval service records its own decision
and claim. An interrupted grant write can retry against the same
already claimed approval, subject to the original validity checks.

Fleet sends approval requests and claims only through the local
same-user OxidePM main socket. OxidePM owns the human decision path.
Keep its noninteractive approval setting disabled during deployment.
The grant CLI also requires a terminal confirmation. Keep agents in
a separate Linux user or container that can reach only the agent
socket. A process with the operator's Linux UID can imitate terminal
input and write private Fleet state.

A pinned peer can sign misleading offers if its signing key is
compromised. Remove the affected pin and revoke its outstanding
grants on the receiver. Revocation acts on that receiver's Fleet
records. It cannot undo work already carried out by a person.

The test setup uses two private Fleet homes, copied files, and a
fixture for the local approval protocol. Live enrollment, transport
and terminal policy require owner verification.
