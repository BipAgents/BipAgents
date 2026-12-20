#!/usr/bin/env bash
# The same probe must reject the old, writable bind mount.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/work" "$tmp/share"
printf first > "$tmp/share/old"
if podman run -i --rm --network none --cap-drop=ALL --security-opt=no-new-privileges \
    -v "$tmp/work:/workspace:rw,Z" -v "$tmp/share:/partage:rw,Z" localhost/bip-guard:test \
    python3 - < tests/guard/operations.py 2>"$tmp/error"; then
    exit 1
fi
grep 'AssertionError: unguarded write' "$tmp/error"
test ! -e "$tmp/share/old"
