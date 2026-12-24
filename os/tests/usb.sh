#!/bin/sh
# A dead USB controller, with a scripted kernel.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
d=$t/sys/bus/pci/drivers/xhci_hcd
mkdir -p "$t/bin" "$t/run" "$d" "$t/sys/bus/platform/drivers/xhci-hcd"
ln -s "$t" "$d/0000:01:00.0"
printf '#!/bin/sh\ncat "%s/log"\n' "$t" > "$t/bin/journalctl"
# What the driver was told by then.
printf '#!/bin/sh\necho "unbound $(cat "%s/unbind") bound $(cat "%s/bind")" >> "%s/order"\n' "$d" "$d" "$t" > "$t/bin/sleep"
chmod +x "$t/bin/"*
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
dies() { # at this uptime
	: > "$d/unbind"; : > "$d/bind"; : > "$t/order"; echo "$1.00 0.00" > "$t/uptime"
	PATH="$t/bin:$PATH" FLIKS_SYS="$t/sys" FLIKS_RUN="$t/run" FLIKS_UPTIME="$t/uptime" \
		"$os/board/common/rootfs/usr/libexec/fliks-usb" 0000:01:00.0 >/dev/null
}
state() { tr '\n' ' ' < "$t/run/fliks-usb.state"; }

cat > "$t/log" <<'EOF'
hwmon hwmon1: Undervoltage detected!
xhci_hcd 0000:01:00.0: xHCI host controller not responding, assume dead
xhci_hcd 0000:01:00.0: HC died; cleaning up
usb 2-2: USB disconnect, device number 2
EOF
dies 135
ok "let go, then taken again" '[ "$(cat "$t/order")" = "unbound 0000:01:00.0 bound " ] && [ "$(cat "$d/bind")" = 0000:01:00.0 ]'
ok "for want of power" '[ "$(state)" = "result=ok power=1 count=1 at=135 " ]'
sed -i 1d "$t/log"; dies 300
ok "for another reason" '[ "$(state)" = "result=ok power=0 count=2 at=300 " ]'
dies 400
code=0; dies 500 || code=$?
ok "not a fourth time in an hour" '[ $code = 1 ] && [ ! -s "$d/bind" ] && [ "$(state)" = "result=dead power=0 count=3 at=500 " ]'
dies 4200
ok "again later" 'state | grep -q "result=ok .*count=1 "'
rm "$d/0000:01:00.0"; code=0; dies 9000 || code=$?
ok "a controller nobody holds" '[ $code = 1 ] && state | grep -q result=dead'

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
