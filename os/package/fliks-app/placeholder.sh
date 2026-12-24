#!/bin/sh
# Stands in for the app: says it started, leaves the boot logo on screen.
# "idle": nothing plays. An update is only kept once the app has said it.
touch "${RUNTIME_DIRECTORY:-/run/fliks}/healthy" "${RUNTIME_DIRECTORY:-/run/fliks}/idle"
while :; do
	systemd-notify WATCHDOG=1
	sleep 20
done
