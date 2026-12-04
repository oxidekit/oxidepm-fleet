# Agent routing

A project uses only accounts owned by its configured owner. Fleet validates
every allowed agent when it loads the configuration. Each agent must reference
an existing account with the same owner as the project.

Keep `fleet.toml` in the private Fleet home with mode `0600`. Use labels
for agents, owners, accounts, commands, and models. The
[configuration schema](../config/fleet.schema.json) describes each field.

```toml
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
```

Run `fleet route --project sample --capability rust --cost-max mid --explain`
to see each allowed agent and the decision. Add `--json` for structured
output. Fleet checks capabilities, cost, active holds, and both quota windows,
then keeps an eligible sticky choice for up to `sticky_secs` (default 3600).
With no sticky choice, it selects the cheapest eligible agent or the first
eligible agent when `prefer = "first"`. Add these options under `[router]`.

A reading at or above `low_quota_pct` (default 85) rules out the agent.
A missing reading appears as unknown and leaves the agent eligible.
A stale reading rules out the agent unless `allow_stale_meters = true`.
The quota limit still applies to an allowed stale reading. When every agent
is ruled out, the result is a wait. Each audit record contains the project,
the chosen agent, and counts.
