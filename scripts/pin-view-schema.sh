#!/bin/sh
set -eu
if [ "$#" -ne 2 ]; then
    echo 'usage: scripts/pin-view-schema.sh ADAPTERS_REPO REF' >&2
    exit 2
fi
repo=$(cd "$1" && pwd) || exit 1
cd "$(dirname "$0")/../contract"
ref=$(git -C "$repo" rev-parse --verify --end-of-options "$2^{commit}")
stage=$(mktemp -d "${TMPDIR:-${XDG_CACHE_HOME:-$HOME/.cache}}/fleet-pin.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir "$stage/schemas"
printf '%s\n' "$ref" > "$stage/PINNED"
for file in schemas/*.schema.json; do
    git -C "$repo" show "$ref:ui-web/$file" > "$stage/$file"
    printf '%s\n' "ui-web/$file" >> "$stage/PINNED"
done
cp LICENSE-APACHE "$stage/"
(cd "$stage" && sha256sum schemas/*.schema.json LICENSE-APACHE > SHA256SUMS)
cp "$stage"/schemas/*.schema.json schemas/
cp "$stage"/PINNED "$stage"/SHA256SUMS .
