#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

check_absent() {
    if grep -REn --include="*.rs" --exclude="tests.rs" --exclude="*_test.rs" -- "$1" "$2"; then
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

# The named reminder is the only reference to publishing through Git.
check_bundle_commands() {
    status=0
    git_commands=$(grep -REn --include="*.rs" \
        'git[[:space:]]+(push|send-pack|receive-pack|tag)([[:space:][:punct:]]|$)|"(push|send-pack|receive-pack|tag)"' \
        crates/fleet-fed/src crates/fleet/src/handoff_bundle.rs) || status=$?
    [ "$status" -le 1 ] || return "$status"
    if printf '%s\n' "$git_commands" | grep -vE \
        '^crates/fleet-fed/src/bundle/mod\.rs:[0-9]+:pub const PUSH_REMINDER: &str = "[^"]*";$' | grep .; then
        echo "prohibited Git command in Fleet hand-off sources" >&2
        return 1
    fi
}
check_bundle_commands
check_absent '(session_id|api_key|access_token|refresh_token|Authorization)' crates/fleet-fed/src/bundle
