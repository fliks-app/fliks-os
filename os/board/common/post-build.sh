#!/bin/bash
# Read-only root: mount points and links into /data and /run, then checks.
set -e
t=$1
mkdir -p "$t/data" "$t/media" "$t/etc/NetworkManager/system-connections"
ln -sfn /run/NetworkManager/resolv.conf "$t/etc/resolv.conf"
: > "$t/etc/machine-id"
for u in getty@.service serial-getty@.service autovt@.service ctrl-alt-del.target \
	NetworkManager-wait-online.service systemd-networkd-wait-online.service \
	network.service bluealsa-aplay.service; do
	ln -sfn /dev/null "$t/etc/systemd/system/$u"
done
rm -rf "$t/etc/systemd/system/getty.target.wants" "$t/etc/systemd/system/network-online.target.wants"
[ -s "$t/etc/fliks-device" ] || { echo "no /etc/fliks-device from the device's folder" >&2; exit 1; }
# The dev variant is the one with dropbear selected.
die() { echo "$*" >&2; exit 1; }
variant=release
[ ! -e "$t/usr/bin/dropbear" ] && [ ! -e "$t/usr/sbin/dropbear" ] || variant=dev
if [ $variant = release ]; then
	# A box that leaves home has the app, both keys and a version of its own.
	[ "$(head -c4 "$t/usr/bin/fliks-tv" | tail -c3)" = ELF ] || die "release: no app (FLIKS_APP_BINARY)"
	[ -n "${FLIKS_UPDATE_PUBKEY:-}" ] && [ -n "${FLIKS_UPDATE_SPARE_PUBKEY:-}" ] ||
		die "release: two update keys (FLIKS_UPDATE_PUBKEY, FLIKS_UPDATE_SPARE_PUBKEY)"
	! cmp -s "$FLIKS_UPDATE_PUBKEY" "$FLIKS_UPDATE_SPARE_PUBKEY" || die "release: the two update keys are the same"
	echo "${FLIKS_VERSION:-}" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+' || die "release: FLIKS_VERSION=x.y.z"
else
	[ -z "${FLIKS_UPDATE_SPARE_PUBKEY:-}" ] || die "dev: a development key only"
fi
printf 'VERSION=%s\nVARIANT=%s\n' "${FLIKS_VERSION:-0.1.0}" $variant > "$t/etc/fliks/release"

# Public keys only: a signing key never enters the tree or the image.
key() {
	rm -f "$t/etc/fliks/$2"
	[ -n "$1" ] || return 0
	grep -q 'PUBLIC KEY' "$1" && ! grep -q 'PRIVATE KEY' "$1" || die "$2: not a public key"
	install -m 0644 "$1" "$t/etc/fliks/$2"
}
key "${FLIKS_UPDATE_PUBKEY:-}" update.pub
key "${FLIKS_UPDATE_SPARE_PUBKEY:-}" update-spare.pub

# Dev variant only: key login, host keys on /data.
if [ $variant = dev ]; then
	install -D -m 0600 "${FLIKS_SSH_KEY:?dev variant needs FLIKS_SSH_KEY}" "$t/root/.ssh/authorized_keys"
	chmod 0700 "$t/root/.ssh"
	rm -rf "$t/etc/dropbear"
	ln -s /data/dropbear "$t/etc/dropbear"
	mkdir -p "$t/etc/default"
	echo 'DROPBEAR_ARGS=-s' > "$t/etc/default/dropbear"
	# The log of this boot and of the last one, readable from the card when the network is not.
	cat > "$t/etc/systemd/system/fliks-log.service" <<-'UNIT'
		[Unit]
		Description=Copy the log to the card
		After=fliks-data.service
		Requires=fliks-data.service

		[Service]
		ExecStartPre=-/bin/mv -f /data/boot.log /data/boot.1.log
		ExecStart=/bin/sh -c 'journalctl -b -f -n all -o short-monotonic > /data/boot.log & while sleep 60; do sync; done'
		UMask=0022
	UNIT
	ln -sfn ../fliks-log.service "$t/etc/systemd/system/multi-user.target.wants/fliks-log.service"
	# Development runs programs from /data/dev and /run.
	for u in fliks-app fliks-fetch; do
		mkdir -p "$t/etc/systemd/system/$u.service.d"
		printf '[Service]\nNoExecPaths=\n' > "$t/etc/systemd/system/$u.service.d/dev.conf"
	done
else
	rm -rf "$t/root/.ssh" "$t/etc/systemd/system/fliks-app.service.d/dev.conf" "$t/etc/systemd/system/fliks-fetch.service.d/dev.conf"
fi

# libv4l's DVB charsets: their glibc helpers are not copied, and nothing here reads DVB.
rm -f "$t/usr/lib/gconv/ARIB-STD-B24.so" "$t/usr/lib/gconv/EN300-468-TAB00.so" "$t/usr/lib/gconv/gconv-modules"

# Modules depmod cannot read are never loaded: no GPU, no Wi-Fi.
find "$t/lib/modules" -name modules.dep -size +0 | grep -q . || { echo "modules.dep is empty" >&2; exit 1; }

# Every library named by a binary must be in the image (the app is built elsewhere).
have=$(find "$t/usr/lib" "$t/lib" -name '*.so*' -printf '%f\n' | sort -u)
missing=$(find "$t/usr/bin" "$t/usr/sbin" "$t/usr/lib" "$t/usr/libexec" -type f -exec "${TARGET_READELF:-$HOST_DIR/bin/aarch64-linux-readelf}" -d {} + 2>/dev/null |
	sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u | grep -vxF "$have" || true)
[ -z "$missing" ] || { echo "missing libraries: $missing" >&2; exit 1; }
