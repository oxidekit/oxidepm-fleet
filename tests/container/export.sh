#!/bin/sh
set -eu
cd /srv/fleet-export
export FLEET_HOME=/srv/fleet-export
exec /proof-bin/fleet export </dev/null
