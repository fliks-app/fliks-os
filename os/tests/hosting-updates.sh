#!/bin/sh
# Two signed updates of a server file, for tests/hosting-guest.sh: hosting-updates.sh SERVER_FILE IMAGES OUT MODEL
# good.tar and again.tar are the same server; broken.tar changes the database like a migration, then never starts.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
file=$1 images=$2 out=$3 model=$4
# A box only takes bundles of its own variant.
variant=$(unsquashfs -cat "$images/rootfs.squashfs" etc/fliks/release | sed -n 's/^VARIANT=//p')
[ "$variant" != dev ] || export FLIKS_DEV_BUNDLE=1
t=$(mktemp -d "$(dirname "$out")/updates.XXXXXX")
trap 'chmod -R u+rwX "$t"; rm -rf "$t"' EXIT
mkdir "$t/images"
FLIKS_KEY_PASS='' "$os/scripts/keygen.sh" "$t/key" >/dev/null 2>&1
echo "model=$model" > "$t/images/fliks-device"
bundle() {
	printf 'VERSION=%s\nVARIANT=%s\n' "$2" "$variant" > "$t/images/release"
	FLIKS_KEY_PASS='' "$os/scripts/make-update.sh" "$t/images" "$2" "$t/key/update.key" "$t/$1.tar" https://example.org/x.tar >/dev/null
}
ln "$file" "$t/images/server.squashfs" 2>/dev/null || cp "$file" "$t/images/server.squashfs"
bundle good 1.1.0
bundle again 1.1.1
unsquashfs -q -n -d "$t/root" "$file" >/dev/null
chmod u+w "$t/root/box" "$t/root/box/server"
cat > "$t/root/box/server" <<'SERVER'
#!/bin/sh
export PATH=/usr/lib/postgresql/18/bin:/usr/local/bin:/usr/bin
PGPASSWORD=$(cat "$CREDENTIALS_DIRECTORY/db-password")
export PGPASSWORD PGHOST=127.0.0.1 PGUSER=fliks_app PGDATABASE=fliks
d=/data/data/backups/pre-migration
mkdir -p $d
pg_dump -Fc -B -f "$d/fliks-pre-migration-v9-$$.dump"
psql -q -c "INSERT INTO _sqlx_migrations SELECT 99999999999999, 'broken', now(), true, checksum, 0 FROM _sqlx_migrations LIMIT 1" \
	-c "UPDATE users SET username = 'broken'"
exit 1
SERVER
rm "$t/images/server.squashfs"
mksquashfs "$t/root" "$t/images/server.squashfs" -all-root -comp zstd -Xcompression-level 1 -quiet -no-progress
bundle broken 1.2.0
cp "$t/key/update.pub" "$t/"
tar -C "$t" -cf "$out" update.pub good.tar again.tar broken.tar
