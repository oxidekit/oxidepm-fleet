#!/bin/sh
set -eu
if [ "$#" -ne 3 ]; then
    echo 'usage: scripts/record-view-fixtures.sh SYNTHETIC_SNAPSHOT SYNTHETIC_EVENTS OUTPUT_DIR' >&2
    exit 2
fi
exec "${FLEET_PYTHON:-python3}" "$(dirname "$0")/record_view_fixtures.py" "$@"
