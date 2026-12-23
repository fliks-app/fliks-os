#!/bin/bash
# Read-only root: mount points and links into /data and /run, then checks.
set -e
t=$1
mkdir -p "$t/data" "$t/etc/NetworkManager/system-connections"
ln -sfn /run/NetworkManager/resolv.conf "$t/etc/resolv.conf"
: > "$t/etc/machine-id"
for u in getty@.service serial-getty@.service autovt@.service ctrl-alt-del.target \
	NetworkManager-wait-online.service systemd-networkd-wait-online.service \
	network.service bluealsa-aplay.service; do
	ln -sfn /dev/null "$t/etc/systemd/system/$u"
done
rm -rf "$t/etc/systemd/system/getty.target.wants" "$t/etc/systemd/system/network-online.target.wants"
[ -s "$t/etc/fliks-device" ] || { echo "no /etc/fliks-device from the device's folder" >&2; exit 1; }
printf 'VERSION=%s\n' "${FLIKS_VERSION:-0.1.0}" > "$t/etc/fliks/release"

# Public key only: the signing key never enters the tree or the image.
rm -f "$t/etc/fliks/update.pub"
if [ -n "$FLIKS_UPDATE_PUBKEY" ]; then
	grep -q 'PUBLIC KEY' "$FLIKS_UPDATE_PUBKEY"
	install -m 0644 "$FLIKS_UPDATE_PUBKEY" "$t/etc/fliks/update.pub"
fi

# Dev variant only (dropbear selected): key login, host keys on /data.
if [ -e "$t/usr/bin/dropbear" ] || [ -e "$t/usr/sbin/dropbear" ]; then
	install -D -m 0600 "${FLIKS_SSH_KEY:?dev variant needs FLIKS_SSH_KEY}" "$t/root/.ssh/authorized_keys"
	chmod 0700 "$t/root/.ssh"
	rm -rf "$t/etc/dropbear"
	ln -s /data/dropbear "$t/etc/dropbear"
	mkdir -p "$t/etc/default"
	echo 'DROPBEAR_ARGS=-s' > "$t/etc/default/dropbear"
else
	rm -rf "$t/root/.ssh"
fi

# libv4l's DVB charsets: their glibc helpers are not copied, and nothing here reads DVB.
rm -f "$t/usr/lib/gconv/ARIB-STD-B24.so" "$t/usr/lib/gconv/EN300-468-TAB00.so" "$t/usr/lib/gconv/gconv-modules"

# Every library named by a binary must be in the image (the app is built elsewhere).
have=$(find "$t/usr/lib" "$t/lib" -name '*.so*' -printf '%f\n' | sort -u)
missing=$(find "$t/usr/bin" "$t/usr/sbin" "$t/usr/lib" "$t/usr/libexec" -type f -exec "${TARGET_READELF:-$HOST_DIR/bin/aarch64-linux-readelf}" -d {} + 2>/dev/null |
	sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u | grep -vxF "$have" || true)
[ -z "$missing" ] || { echo "missing libraries: $missing" >&2; exit 1; }
