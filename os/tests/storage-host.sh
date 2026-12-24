#!/bin/sh
# Inside the container of qemu.sh: a NAS and six USB disks around the virtual machine.
set -eu
cd /tmp
truncate -s 64M exfat ntfs ext4 fat blank
mkfs.exfat -q -L Elements exfat >/dev/null
mkfs.ntfs -q -F -L Elements ntfs >/dev/null 2>&1
mkfs.vfat -F 32 -n STICK fat >/dev/null
mkfs.ext4 -q -L Films -E root_owner=0:0 ext4
truncate -s 130M parts
printf 'label: gpt\nstart=2048, size=131072\nstart=133120, size=131072\n' | /sbin/sfdisk -q parts
mkfs.ext4 -q -L PartA -E offset=1048576 parts 64M
mkfs.ext4 -q -L PartB -E offset=68157440 parts 64M
mkdir -p /nas/films/deep /nas/open
echo film > /nas/films/film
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
NFS_CORE_PARAM { allow_set_io_flusher_fail = true; }
EXPORT { Export_Id = 1; Path = /new; Pseudo = /new; Access_Type = RW; Squash = None; Protocols = 4; FSAL { Name = MEM; } }
EXPORT { Export_Id = 2; Path = /old; Pseudo = /old; Access_Type = RW; Squash = None; Protocols = 3; FSAL { Name = MEM; } }
S
mkdir -p /run/rpcbind
rpcbind -w
mkdir -p /run/ganesha /var/lib/nfs/ganesha
ganesha.nfsd -f /tmp/ganesha.conf -L /tmp/ganesha.log
sleep 2
set -- "$@" -device qemu-xhci -netdev user,id=n0 -device virtio-net-pci,netdev=n0,romfile=
for d in exfat ntfs ext4 fat blank parts; do
	set -- "$@" -drive "if=none,id=$d,file=/tmp/$d,format=raw" -device "usb-storage,drive=$d"
done
# By program: Samba renames its processes.
nas() { for p in /proc/[0-9]*; do case $(cat "$p/comm") in smbd*) kill "-$1" "${p#/proc/}" ;; esac; done; }
timeout 1200 qemu-system-aarch64 "$@" -snapshot -nographic -no-reboot | while IFS= read -r line; do
	printf '%s\n' "$line"
	# The NAS stops answering without closing anything, as when its plug is pulled.
	case $line in
	*@nas-off*) nas STOP ;;
	*@nas-on*) nas CONT ;;
	esac
done
[ -s ganesha.log ] && grep FATAL ganesha.log || true
