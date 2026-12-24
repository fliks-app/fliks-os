#!/bin/sh
# pointer.sh against a local repository and a stand-in for gh.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin" "$t/keys" "$t/releases"
git init -q --bare "$t/site.git"
for k in update spare other; do
	openssl ecparam -name prime256v1 -genkey -noout -out "$t/$k.key"
	openssl ec -in "$t/$k.key" -pubout -out "$t/keys/$k.pub" 2>/dev/null
done
mv "$t/keys/spare.pub" "$t/keys/update-spare.pub"
rm "$t/keys/other.pub"

cat > "$t/bin/gh" <<'GH'
#!/bin/sh
# release view TAG ... | release download TAG -D DIR -p A -p B
dir=$RELEASES/$3
if [ "$2" = view ]; then [ -e "$dir/draft" ] && echo true || echo false; exit 0; fi
cp "$dir/$7" "$dir/$9" "$5/"
GH
chmod +x "$t/bin/gh"

release() { # tag, signing key [model]
	mkdir -p "$t/releases/$1"
	m=$t/releases/$1/${3:-pi4}.manifest
	printf 'format=1\nmodel=%s\nversion=%s\n' "${3:-pi4}" "${1##*v}" > "$m"
	openssl dgst -sha256 -sign "$t/$2.key" -out "$m.sig" "$m"
}
point() { PATH=$t/bin:$PATH RELEASES=$t/releases FLIKS_KEYS=$t/keys PAGES_REMOTE=$t/site.git "$here/pointer.sh" "$@" 2>&1; }
at() { git -C "$t/site.git" show "gh-pages:v1/${2:-pi4}/$1/manifest" | sed -n 's/^version=//p'; }
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }

release v1.0.0 update
release v1.1.0 spare
release v1.2.0 other
release v1.3.0 update
touch "$t/releases/v1.3.0/draft"
point beta v1.0.0 >/dev/null
ok "first publish creates the site" '[ "$(at beta)" = 1.0.0 ]'
point stable v1.0.0 >/dev/null
point beta v1.1.0 >/dev/null
ok "beta moves, stable stays; spare key accepted" '[ "$(at beta)" = 1.1.0 ] && [ "$(at stable)" = 1.0.0 ]'
ok "same pointer twice" 'point beta v1.1.0 | grep -q already'
ok "unknown key refused" '! point beta v1.2.0 >/dev/null && [ "$(at beta)" = 1.1.0 ]'
ok "draft refused" '! point beta v1.3.0 >/dev/null'
ok "bad tag refused" '! point beta main >/dev/null'
release server-v7.9.0 update server-arm64
point beta server-v7.9.0 >/dev/null
ok "a server has its own channel" '[ "$(at beta server-arm64)" = 7.9.0 ] && [ "$(at beta)" = 1.1.0 ]'
release server-v7.9.1 update server-arm64
sed -i s/server-arm64/pi4/ "$t/releases/server-v7.9.1/server-arm64.manifest"
openssl dgst -sha256 -sign "$t/update.key" -out "$t/releases/server-v7.9.1/server-arm64.manifest.sig" "$t/releases/server-v7.9.1/server-arm64.manifest"
ok "a system published as a server is refused" '! point beta server-v7.9.1 >/dev/null && [ "$(at beta server-arm64)" = 7.9.0 ]'

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
