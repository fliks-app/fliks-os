# shellcheck shell=sh
# An update on the real partitions, twice: gone back from, then kept. qemu.sh puts it before a suite.
update_check() {
	echo "=== update on the real partitions"
	update=$(
		t=$(mktemp -d); cd $t || exit; mkdir etc etc/fliks dt work
		openssl ecparam -name prime256v1 -genkey -noout -out key; openssl ec -in key -pubout -out etc/fliks/update.pub 2>/dev/null
		cp /etc/fliks-device etc/; printf 'VERSION=0.1.0\nVARIANT=release\n' > etc/fliks/release
		for f in boot-a.vfat boot-b.vfat root.squashfs; do head -c 3000000 /dev/urandom > $f; done
		echo "wrote: $(sha256sum < root.squashfs)"
		gzip boot-a.vfat boot-b.vfat
		{ printf 'format=1\nkind=os\nvariant=release\nversion=0.2.0\n'; grep '^model=' etc/fliks-device; sha256sum boot-a.vfat.gz boot-b.vfat.gz root.squashfs; } > manifest
		openssl dgst -sha256 -sign key -out manifest.sig manifest
		tar -cf b.tar manifest manifest.sig boot-a.vfat.gz boot-b.vfat.gz root.squashfs
		old() { printf '\000\000\000\002' > dt/partition; printf '\000\000\000\000' > dt/tryboot; }
		trial() { printf '\000\000\000\003' > dt/partition; printf '\000\000\000\001' > dt/tryboot; }
		export FLIKS_ETC=$t/etc FLIKS_DT=$t/dt FLIKS_WORK=$t/work FLIKS_REBOOT="echo REBOOT"
		cp b.tar again.tar
		old; fliks-update install $t/b.tar 2>&1
		# Not confirmed in time: the trial's timer restarts, and the old system says it came back.
		trial; echo "timed out: $(fliks-update check-trial 2>&1)"
		old; fliks-update confirm 2>&1
		echo "gone back: $(tr "\n" " " < work/state)default=$(/usr/libexec/fliks-boot default)"
		fliks-update install $t/again.tar 2>&1
		trial
		# The image has no "timeout": a watcher ends a confirmation that never comes.
		fliks-update confirm 2>&1 &
		confirm=$!
		(sleep 300 && kill $confirm) >/dev/null 2>&1 &
		wait $confirm
		kill $! 2>/dev/null
		echo "kept: $(tr "\n" " " < work/state)default=$(/usr/libexec/fliks-boot default)"
	)
	echo "$update"
	case $update in *"timed out: REBOOT"*"gone back: result=returned version=0.2.0 tries=1 why=app default=a"*) ;; *) fail "a failed update did not go back" ;; esac
	case $update in *"kept: result=ok version=0.1.0 tries=0 default=b"*) ;; *) fail "the update was not kept" ;; esac
}
