# Project gates

Fleet reads paths and line counts from a diff summary. The default policy
uses automated gates for both tiers. Public changes, native and engine
code, release and signing files, networking and security files, configuration
and plug-ins, and changes above 500 added plus removed lines are high tier.
Docs, text, and fixtures are low tier when no high-tier rule matches.
Unclassified paths are high tier. Mixed diffs take the highest tier.

Run `fleet gate assess --fixture diff.json --json` with the project, lane,
revision, author, visibility, line counts, and paths.

```json
{
  "key": {"project": "sample", "lane": "docs", "revision": "draft"},
  "author": "owner",
  "public": false,
  "added": 40,
  "removed": 10,
  "paths": ["docs/setup.md"]
}
```

To override the policy for a project, put `PROJECT.toml` in the Fleet
home's private `policies` directory. Use mode `0700` on the directory
and `0600` on the file. Omitted settings use the built-in
[default policy](../policies/default.toml). The
[policy schema](../config/gate-policy.schema.json) lists the accepted settings.

```toml
all_high = true
high_required = "one-review"
```

The optional `one-review` check requires one checker other than the author.
The `extra` check requires at least two distinct checkers other than the
author in the same round. `none` is available for a project's low tier.
The `gates` setting records the result of the automated checks.

Record a result with `fleet gate verdict --project sample --lane docs
--revision draft --evidence local-checks-1 --checks-passed --verdict merge`.
Supply `--checker LABEL` for each independent checker when the policy
requires one. Evidence is a local reference. A verdict of `hold` keeps
the revision open for another check with a fresh evidence reference. A
verdict of `merge` closes it. The audit chain records assessments and
results. Use `fleet gate show` to read a recorded revision.

The default sample includes every fifth low-tier assessment per project.
The first recorded verdict on each sampled revision counts toward the
sample hold rate. When that rate exceeds five percent, Fleet samples
every low-tier assessment. Sampling and the current interval are visible
in assessment and audit records.
