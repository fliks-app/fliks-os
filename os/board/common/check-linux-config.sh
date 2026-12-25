#!/bin/sh
# What a kernel fragment turns off is still off: check-linux-config.sh CONFIG FRAGMENT...
set -eu
config=$1
shift
# Read on their own: a missing fragment must fail, not pass as empty.
asked=$(cat "$@")
on=$(echo "$asked" | sed -n 's/^\(CONFIG_[A-Za-z0-9_]*\)=n$/\1/p' | sort -u | while read -r name; do
	grep -q "^$name=" "$config" && printf '%s ' "$name" || true
done)
[ -z "$on" ] || { echo "kernel: asked off, yet on: $on" >&2; exit 1; }
