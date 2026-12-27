#!/bin/sh
# Points a channel of fliksos-ota-manifest.fliks.media at a published release: pointer.sh beta|stable vX.Y.Z
# server-vX.Y.Z is the box's own server, with its channels beside those of the system.
# The site is the gh-pages branch; only the manifest and its signature move.
set -eu
channel=$1 tag=$2 files=rpi version=${2#v}
# One server file for each kind of processor.
case $tag in server-v*) files='server-*' version=${tag#server-v} ;; esac
die() { echo "pointer: $*" >&2; exit 1; }
case $channel in beta | stable) ;; *) die "channel: beta or stable" ;; esac
echo "$tag" | grep -qxE '(server-)?v[0-9]+\.[0-9]+\.[0-9]+' || die "not a release tag: '$tag'"
keys=${FLIKS_KEYS:-os/keys}
remote=${PAGES_REMOTE:-https://github.com/$GITHUB_REPOSITORY}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT

[ "$(gh release view "$tag" --json isDraft --jq .isDraft)" = false ] || die "$tag is not published"
mkdir "$t/new"
gh release download "$tag" -D "$t/new" -p "$files.manifest" -p "$files.manifest.sig"
signed() { openssl dgst -sha256 -verify "$keys/$1" -signature "$m.sig" "$m" >/dev/null 2>&1; }
for m in "$t/new"/*.manifest; do
	signed update.pub || signed update-spare.pub || die "bad signature on $tag"
	grep -qx "version=$version" "$m" || die "the manifest of $tag names another version"
	grep -qx "model=$(basename "$m" .manifest)" "$m" || die "the manifest of $tag is for something else"
done

[ -n "${PAGES_REMOTE:-}" ] || gh auth setup-git
if git ls-remote --exit-code "$remote" refs/heads/gh-pages >/dev/null 2>&1; then
	git clone -q --depth 1 -b gh-pages "$remote" "$t/site"
else
	git init -q -b gh-pages "$t/site"
	git -C "$t/site" remote add origin "$remote"
fi
site=$t/site
# A box checks with the keys of its own image: those of the system the channel gives now must accept this.
now=$(sed -n 's/^version=//p' "$site/v1/rpi/$channel/manifest" 2>/dev/null) || now=
if [ -n "$now" ] && [ "$tag" != "v$now" ] && [ "${FLIKS_REMOVED:-}" != "v$now" ]; then
	keys=$t/live
	mkdir "$keys"
	for key in update.pub update-spare.pub; do
		gh api "repos/{owner}/{repo}/contents/os/keys/$key?ref=v$now" -H 'Accept: application/vnd.github.raw' >"$keys/$key" || rm "$keys/$key"
	done
	[ -n "$(ls "$keys")" ] || die "cannot read the keys of v$now. Only if that release is gone for good: FLIKS_REMOVED=v$now"
	for m in "$t/new"/*.manifest; do
		signed update.pub || signed update-spare.pub || die "boxes on v$now would refuse $tag: see the key rotation in os/README.md"
	done
fi
for m in "$t/new"/*.manifest; do
	to=$site/v1/$(basename "$m" .manifest)/$channel
	mkdir -p "$to"
	cp "$m" "$to/manifest"
	cp "$m.sig" "$to/manifest.sig"
done
echo fliksos-ota-manifest.fliks.media > "$site/CNAME"
touch "$site/.nojekyll"
git -C "$site" add -A
git -C "$site" diff --cached --quiet && { echo "$channel is already at $tag"; exit 0; }
git -C "$site" -c user.name='github-actions[bot]' -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
	commit -qm "chore(pages): point $channel at $tag"
git -C "$site" push -q origin gh-pages
# A push made with GITHUB_TOKEN does not build Pages by itself.
[ -n "${PAGES_REMOTE:-}" ] || gh api -X POST "repos/$GITHUB_REPOSITORY/pages/builds" >/dev/null
echo "$channel is at $tag"
