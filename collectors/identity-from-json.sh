#!/bin/sh
set -eu
if [ "$#" -ne 2 ]; then
    exit 2
fi
name=${1##*/}
account=${name%.json}
if result=$(fleet identity check --account="$account" -- "$1" "$2" 2>/dev/null); then
    case "$result" in
        match|mismatch|unknown) printf '%s\n' "$result"; exit 0 ;;
    esac
fi
printf '%s\n' unknown
exit 1
