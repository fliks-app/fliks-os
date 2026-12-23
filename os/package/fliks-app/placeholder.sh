#!/bin/sh
# Stands in for the app: says it started, leaves the boot logo on screen.
touch "${RUNTIME_DIRECTORY:-/run/fliks}/healthy"
exec sleep infinity
