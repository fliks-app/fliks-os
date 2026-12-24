#!/bin/sh
# Creates an update signing key, outside the repository: keygen.sh [dir]
#   Passphrase: FLIKS_KEY_PASS, asked for when unset, none when empty (development keys).
set -eu
dir=${1:-$HOME/.config/fliks-os}
[ ! -e "$dir/update.key" ] || { echo "$dir/update.key exists" >&2; exit 1; }
umask 077
mkdir -p "$dir"
cipher=-aes-256-cbc
[ "${FLIKS_KEY_PASS-unset}" != "" ] || cipher=
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 $cipher ${FLIKS_KEY_PASS:+-pass env:FLIKS_KEY_PASS} -out "$dir/update.key"
openssl pkey -in "$dir/update.key" ${FLIKS_KEY_PASS+-passin env:FLIKS_KEY_PASS} -pubout -out "$dir/update.pub"
echo "$dir/update.key (keep secret, back it up)"
echo "$dir/update.pub (FLIKS_UPDATE_PUBKEY or FLIKS_UPDATE_SPARE_PUBKEY for builds)"
