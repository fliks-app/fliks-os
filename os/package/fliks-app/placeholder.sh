#!/bin/sh
# Stands in for the app: says it started, leaves the boot logo on screen.
touch "${RUNTIME_DIRECTORY:-/run/fliks}/healthy"
while :; do
	systemd-notify WATCHDOG=1
	sleep 20
done
