#!/bin/sh
# Fails when an app binary carries the dev doors: scripts/check-release-app.sh <fliks-tv>.
set -eu
[ -s "$1" ] || { echo "no binary: $1" >&2; exit 2; }
if grep -aoE 'FLIKS_TV_(SCRIPT|CONTROL|MPV_SOCKET)|SLINT_MCP_PORT' "$1" | sort -u | grep .; then
    echo "dev build: $1" >&2
    exit 1
fi
echo "no dev access: $1"
