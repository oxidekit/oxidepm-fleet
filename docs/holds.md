# Holds

A person can run `fleet hold set APP --reason REASON [--for DURATION]`
or `fleet hold lift APP`. Fleet requires a terminal on stdin, prints the
arguments it will pass to OxidePM, and waits for the person to type
`yes`. It runs the existing host command with the user's home and path
settings, a ten-second deadline, and bounded output. The host applies
its own hold policy. A successful response records the change and clears
sticky choices for the affected project. A failed command reports its
cleaned diagnostic.

A hold parks future launches. A process that is already running continues
to run. The first start of a brand-new app is outside the host hold hook.
Fleet routing reports a held lane as waiting and shows the reason and expiry.

Use `fleet hold observe --fixture STATUS.json` to import synthetic version 1
OxidePM process status. The local registry also reads a new private
`hold-observations.json` fixture from the Fleet home. On a new, changed,
or removed hold, Fleet clears
affected sticky choices. Sentinel's known circuit-breaker and log-rule
reasons are shown as Sentinel. Other imported app holds with no known
source are shown as unknown.

Use `fleet hold list --json` for cached app and Guard tag holds. App status
and Guard entries have independent freshness. A person can update the
Guard cache on demand with `fleet hold list --refresh-guard`. A
`project:NAME` or `account:LABEL` tag also affects Fleet routing. Set a Guard
tag rule with `fleet hold set TAG --tag --reason REASON --until RFC3339`
and lift it with `fleet hold lift TAG --tag`. Guard controls rule
ownership. Refresh the list after lifting a Guard rule to see the remaining
rules for that tag.

`fleet route --project PROJECT --lane LANE` records a sticky choice for
that lane. Without `--lane`, the project label is the default key. Routing
reads the quota file from the Fleet home and uses the cached holds. An
expired hold leaves the next routing decision eligible for reconsideration.
