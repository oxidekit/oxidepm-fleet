# Contributing

Use a Linux glibc host and Rust 1.94. Install rustfmt and Clippy on stable.
Use a private scratch directory for test homes and keep test inputs synthetic.
Coordinate edits to each crate with the maintainer.

Install Python 3 with `jsonschema` for the contract tests. For example, install
`scripts/requirements.txt` into a virtual environment and put its bin
directory on PATH, or set `FLEET_PYTHON` to its Python executable. Install
cargo-deny to check dependency advisories and licenses.

From the repository root, run `scripts/gates.sh main..HEAD`. Set
`CARGO_BIN` to use a local Cargo wrapper. Set `FLEET_MARKER_RULES` to a
file of tab-separated rule names and regular expressions, and
`FLEET_EXPECTED_AUTHOR` to the expected Git author in `Name <email>` format,
to enable those checks. The rule file can live outside the checkout.
The Git range must include all proposed commits.

Check the View API pins against the expected adapter revision with
`scripts/contract-drift.sh /path/to/oxidepm-adapters <commit>`. The
[contract directory](contract/README.md) explains the fixture set.

`ci/checks.yml` is the workflow recipe. Run `actionlint -config-file ci/actionlint.yaml ci/checks.yml`
to check it locally. For container checks, use `Dockerfile.test` with
the source at `/work`, private writable build and temporary directories,
a Cargo registry cache and a Python environment with the contract test
dependency. The container runs the tests and scanners. Run formatting and
Clippy on the host. Pass the Git range to the container with `FLEET_GATE_RANGE`.

## Contributor agreement

Fleet is source-available under the Functional Source License (see
[LICENSE.md](LICENSE.md)). Before a pull request from outside the project can be
merged, its author signs the [Contributor License Agreement](CLA.md) once, by
commenting on the pull request with the sentence the CLA check asks for.
`ci/cla.yml` is the recipe for that check; it becomes `.github/workflows/cla.yml`
when the repository is published.
