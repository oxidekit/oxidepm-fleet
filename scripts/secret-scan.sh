#!/bin/sh
set -eu
exec "${FLEET_PYTHON:-python3}" "$(dirname "$0")/checks.py" secrets "$@"
