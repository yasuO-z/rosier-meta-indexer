#!/bin/sh
# Builds dist/rosier-meta-indexer-<tag>-<arch>-alpine-linux-musl.apk on Alpine
# Linux from a rosier-meta-indexer built there (musl, linked dynamically). Runs
# inside Alpine.
#
#   packaging/linux/apk.sh <tag> <arch> [binary]
#
# The libraries the binary links become so: dependencies; libmpv (mpv-libs)
# is added, since rosier-meta-indexer loads it at run time to play video. Needs
# apk-tools 3 and binutils. With APK_SIGNING_KEY_FILE set, the package is
# signed with that RSA key.
set -eu
cd "$(dirname "$0")/../.."
tag=$1
arch=$2
bin=${3:-target/release/rosier-meta-indexer}

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
install -Dm0755 "$bin" "$root/usr/bin/rosier-meta-indexer"
packaging/linux/desktop-files.sh "$root" "$bin"
doc="$root/usr/share/doc/rosier-meta-indexer"
install -Dm0644 LICENSE "$doc/LICENSE"
install -Dm0644 CHANGELOG.md "$doc/CHANGELOG.md"
install -Dm0644 THIRD_PARTY_LICENSES.html "$doc/THIRD_PARTY_LICENSES.html"
cp -R third_party "$doc/third_party"

deps=$(readelf -d "$bin" | sed -n 's/.*NEEDED.*\[\(.*\)\]/so:\1/p' | tr '\n' ' ')
mkdir -p dist
out="dist/rosier-meta-indexer-${tag}-${arch}-alpine-linux-musl.apk"
# apk-tools 3 (Alpine 3.24 and later) writes the package itself.
apk mkpkg ${APK_SIGNING_KEY_FILE:+--sign-key "$APK_SIGNING_KEY_FILE"} --files "$root" --output "$out" \
  --info "name:rosier-meta-indexer" --info "version:${tag#v}-r0" --info "arch:${arch}" \
  --info "description:Fast viewer for huge folders of pictures and videos with AI metadata indexing" \
  --info "url:https://github.com/yasuO-z/rosier-meta-indexer" --info "license:MIT" \
  --info "depends:${deps}mpv-libs"
echo "$out"
