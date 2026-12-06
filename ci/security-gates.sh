#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

rust_matches() {
    grep -HREn --include="*.rs" --exclude="tests.rs" --exclude="*_test.rs" -- "$@"
}

check_absent() {
    if rust_matches "$1" "$2"; then
        echo "prohibited reference in $2" >&2
        return 1
    else
        status=$?
        [ "$status" -eq 1 ]
    fi
}

check_absent '\.credentials|token|api_key|Authorization' crates/fleetd/src/router
check_absent '(process::(Command|Stdio)|Command::new|\.spawn\()' crates/fleetd/src
check_absent 'git[[:space:]]+(push|merge|tag|update-ref|fetch)([[:space:]]|$)|(^|[^[:alnum:]_])(Command|spawn|execve)([^[:alnum:]_]|$)' crates/fleetd/src/train
check_absent '(/dev/(tty|pts)|stdout\(|stderr\(|print(ln)?!|(^|[^[:alnum:]_])(tmux|fork|execve|Command|Stdio|spawn)([^[:alnum:]_]|$))' crates/fleetd/src/mailbox/delivery.rs
check_absent '(session_id|api_key|access_token|refresh_token|Authorization|Command::new|process::Command)' crates/fleet-fed/src/export.rs
check_absent '(session_id|api_key|access_token|refresh_token|Authorization|Command::new|process::Command)' crates/fleet-fed/src/handoff
check_absent 'approval\.decide|agent\.sock' crates/fleetd/src/approvals.rs

check_absent '(session_id|api_key|access_token|refresh_token|Authorization)' crates/fleet-fed/src/bundle

# Git publication and remote command references are forbidden throughout Fleet.
# Keep the reminder, the hold's flag annotations and the export-only SSH entry
# point as exact source-line exceptions.
pattern='git[[:space:]]+(-[^"]*[[:space:]]+)?(push|send-pack|receive-pack|tag)([[:space:][:punct:]]|$)|"(push|send-pack|receive-pack|tag)"|(^|[^[:alnum:]_])(ssh|ssh2|scp|sftp|remote[-_ ]exec|execve)([^[:alnum:]_.-]|$)|\.exec[[:space:]]*\('
allowed='^crates/fleet-fed/src/bundle/mod\.rs:[0-9]+:pub const PUSH_REMINDER: &str = "Fetch remote-tracking refs first, before running git push\.";$
^crates/fleet/src/hold\.rs:[0-9]+:        #\[arg\(long( = "for")?, (conflicts_with|requires) = "tag"\)\]$
^crates/fleet/src/federation\.rs:[0-9]+:    let mut command = tokio::process::Command::new\("ssh"\);$'
status=0
matches=$(rust_matches "$pattern" crates/*/src) || status=$?
if (( status > 1 )); then
    exit "$status"
fi
status=0
unexpected=$(grep -vE "$allowed|^$" <<<"$matches") || status=$?
if (( status > 1 )); then
    exit "$status"
fi
if [[ -n $unexpected ]]; then
    printf '%s\n' "$unexpected"
    echo "prohibited Git or remote command reference in Fleet sources" >&2
    exit 1
fi
if [[ $(grep -cE "$allowed" <<<"$matches") != 4 ]]; then
    echo "the approved Git reminder, hold annotations or SSH entry point changed" >&2
    exit 1
fi

if grep -HREn --include="*.sh" -- "$pattern" collectors; then
    echo "prohibited Git or remote command reference in collectors" >&2
    exit 1
else
    status=$?
    if (( status != 1 )); then
        exit "$status"
    fi
fi

manifests=$(git ls-files --cached --others --exclude-standard -- ':(glob)**/manifest.json')
if [[ -n $manifests ]]; then
    printf '%s\n' "$manifests"
    echo "Fleet is standalone. Adapter packaging requires a grant and tests for its paths and network access." >&2
    exit 1
fi
