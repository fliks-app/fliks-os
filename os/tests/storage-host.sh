#!/bin/sh
# Inside the container of qemu.sh: a NAS and four USB disks around the virtual machine.
set -eu
cd /tmp
truncate -s 64M exfat ntfs ext4 blank
mkfs.exfat -q -L Elements exfat >/dev/null
mkfs.ntfs -q -F -L Elements ntfs >/dev/null 2>&1
mkfs.ext4 -q -L Films -E root_owner=0:0 ext4
mkdir -p /nas/films/deep /nas/open
echo film > /nas/films/film
echo film > /nfs/film
useradd me
chown -R me /nas/films
chmod 777 /nas/open
cat > /etc/samba/smb.conf <<'S'
[global]
map to guest = Bad User
load printers = no
disable spoolss = yes
[films]
path = /nas/films
valid users = me
read only = no
[open]
path = /nas/open
guest ok = yes
read only = no
S
printf 'ri=ght, 1\nri=ght, 1\n' | smbpasswd -s -a me >/dev/null
smbd -D
cat > ganesha.conf <<'S'
EXPORT { Export_Id = 1; Path = /nfs; Pseudo = /nfs; Access_Type = RW; Squash = None; Protocols = 3,4; Filesystem_Id = 1.1; FSAL { Name = VFS; } }
S
rpcbind
mkdir -p /run/ganesha /var/run/ganesha /var/lib/nfs/ganesha
ganesha.nfsd -f ganesha.conf -L /tmp/ganesha.log
sleep 2
set -- "$@" -device qemu-xhci -netdev user,id=n0 -device virtio-net-pci,netdev=n0
for d in exfat ntfs ext4 blank; do
	set -- "$@" -drive "if=none,id=$d,file=/tmp/$d,format=raw" -device "usb-storage,drive=$d"
done
nas() { for p in $(pidof smbd); do kill "-$1" "$p"; done; }
timeout 1200 qemu-system-aarch64 "$@" -snapshot -nographic -no-reboot | while IFS= read -r line; do
	printf '%s\n' "$line"
	# The NAS stops answering without closing anything, as when its plug is pulled.
	case $line in
	*@nas-off*) nas STOP ;;
	*@nas-on*) nas CONT ;;
	esac
done
[ -s ganesha.log ] && grep -iE 'crit|fatal' ganesha.log | head -5 || true
