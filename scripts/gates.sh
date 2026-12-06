#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."

if [[ $# != 1 ]]; then
    echo "usage: scripts/gates.sh base..head" >&2
    exit 2
fi
range=$1
cargo_bin=${CARGO_BIN:-cargo}
lint_toolchain=${FLEET_LINT_TOOLCHAIN:-stable}
test_toolchain=${FLEET_TEST_TOOLCHAIN:-1.94}

export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_INCREMENTAL=${CARGO_INCREMENTAL:-0}
scratch=${FLEET_GATE_ROOT:-${TMPDIR:-${XDG_CACHE_HOME:-$HOME/.cache}/oxidepm-fleet}}
mkdir -p -m 700 -- "$scratch"
test_root=$(mktemp -d "$scratch/fleet-checks.XXXXXXXX")
trap 'rm -rf -- "$test_root"' EXIT

if [[ ${FLEET_TEST_ONLY:-0} != 1 ]]; then
    "$cargo_bin" "+$lint_toolchain" fmt --all --check
    "$cargo_bin" "+$lint_toolchain" clippy --workspace --all-targets --locked --offline -- -D warnings
fi
if [[ -n ${FLEET_GATE_LOG_DIR:-} ]]; then
    mkdir -p -- "$FLEET_GATE_LOG_DIR"
fi
for mode in native abi8; do
    mkdir -m 700 -p -- "$test_root/$mode/home" "$test_root/$mode/tmp"
    (
        export HOME=$test_root/$mode/home
        export OXIDEPM_HOME=$HOME/oxidepm FLEET_HOME=$HOME/fleet
        export TMPDIR=$test_root/$mode/tmp TMP=$test_root/$mode/tmp TEMP=$test_root/$mode/tmp
        unset OXIDEPM_TEST_LANDLOCK_ABI
        if [[ $mode == abi8 ]]; then
            export OXIDEPM_TEST_LANDLOCK_ABI=8
        fi
        echo "Workspace tests ($mode)"
        if [[ -n ${FLEET_GATE_LOG_DIR:-} ]]; then
            "$cargo_bin" "+$test_toolchain" test --workspace --locked --offline --no-fail-fast \
                2>&1 | tee "$FLEET_GATE_LOG_DIR/workspace-$mode.log"
        else
            "$cargo_bin" "+$test_toolchain" test --workspace --locked --offline --no-fail-fast
        fi
    )
done

if command -v cargo-deny >/dev/null; then
    "$cargo_bin" "+$lint_toolchain" deny --offline check
elif [[ ${FLEET_REQUIRE_DENY:-0} == 1 ]]; then
    echo "cargo-deny is required" >&2
    exit 1
else
    echo "cargo-deny is unavailable. Listing duplicates and declared licenses without an advisory check." >&2
    for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
        echo "Duplicate dependencies ($target)"
        "$cargo_bin" "+$test_toolchain" tree --workspace --locked --offline --target "$target" --duplicates
        echo "Declared dependency licenses ($target)"
        "$cargo_bin" "+$test_toolchain" tree --workspace --locked --offline --target "$target" \
            --prefix none --format '{p}: {l}' | LC_ALL=C sort -u
    done
fi
marker_args=()
if [[ -n ${FLEET_MARKER_RULES:-} ]]; then
    marker_args+=(--rules "$FLEET_MARKER_RULES")
fi
if [[ -n ${FLEET_EXPECTED_AUTHOR:-} ]]; then
    marker_args+=(--author "$FLEET_EXPECTED_AUTHOR")
fi
scripts/marker-scan.sh . "$range" "${marker_args[@]}"
scripts/secret-scan.sh . "$range"
git diff --check
git diff --cached --check
git diff --check "$range"
