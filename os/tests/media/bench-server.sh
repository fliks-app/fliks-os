#!/bin/sh
# A throwaway Fliks holding the bench clips, and other folders read only, each as its own library.
#   bench-server.sh up [name=folder ...]     a name starting with "music" is a music library
#   bench-server.sh down                     removes its containers, volumes and passwords
# BENCH_DIR, BENCH_PORT and FLIKS_IMAGE change the defaults.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bench=${BENCH_DIR:-$HOME/.cache/fliks-os/media/bench}
state=$bench/server
RENDER_GID=$(stat -c %g /dev/dri/renderD128)
export RENDER_GID
export BENCH_PORT="${BENCH_PORT:-4870}" FLIKS_IMAGE="${FLIKS_IMAGE:-ghcr.io/fliks-app/fliks:7.8.0}"

compose() { docker compose --env-file "$state/env" -f "$here/bench-server.yml" -f "$state/libraries.yml" "$@"; }

case ${1:-} in
up)
    shift
    [ -d "$bench/movies" ] || { echo "no clips: run make-clips.sh first" >&2; exit 1; }
    mkdir -p "$state"
    umask 077
    [ -f "$state/env" ] || printf 'DB_PASSWORD=%s\nDB_ADMIN_PASSWORD=%s\n' "$(openssl rand -hex 16)" "$(openssl rand -hex 16)" >"$state/env"
    [ -f "$bench/admin-password" ] || openssl rand -hex 16 >"$bench/admin-password"
    names=clips
    {
        printf 'services:\n  fliks:\n    user: "%s:0"\n    volumes:\n      - "%s:/libraries/clips:ro"\n' "$(id -u)" "$bench/movies"
        for arg; do
            printf '      - "%s:/libraries/%s:ro"\n' "${arg#*=}" "${arg%%=*}"
        done
    } >"$state/libraries.yml"
    for arg; do names="$names ${arg%%=*}"; done
    compose up -d --wait
    # shellcheck disable=SC2086 # one argument per library
    python3 -I "$here/bench.py" setup $names
    ;;
down)
    compose down -v
    rm -f "${state:?}/env" "${state:?}/libraries.yml" "${bench:?}/admin-password"
    ;;
*)
    sed -n '2,5p' "$0" >&2
    exit 1
    ;;
esac
