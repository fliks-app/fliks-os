#!/bin/sh
# Creates the update signing key, outside the repository: keygen.sh [dir]
set -eu
dir=${1:-$HOME/.config/fliks-os}
[ ! -e "$dir/update.key" ] || { echo "$dir/update.key exists" >&2; exit 1; }
umask 077
mkdir -p "$dir"
openssl ecparam -name prime256v1 -genkey -noout -out "$dir/update.key"
openssl ec -in "$dir/update.key" -pubout -out "$dir/update.pub" 2>/dev/null
echo "$dir/update.key (keep secret, back it up)"
echo "$dir/update.pub (FLIKS_UPDATE_PUBKEY for builds)"
