#!/usr/bin/env bash
# build-transitional-deb.sh --from DEB --out DIR: packs the transitional jdv_<version>_all.deb from a built jollydv
# package, and prints its path. Any failure writes nothing into DIR.
set -euo pipefail

me=build-transitional-deb.sh

usage() {
    echo "usage: $me --from DEB --out DIR" >&2
    exit 2
}

from='' out=''
while [ $# -gt 0 ]; do
    case $1 in
        --from | --out)
            [ $# -ge 2 ] || { echo "$me: $1 needs a value" >&2; exit 2; }
            case $1 in
                --from) from=$2 ;;
                --out) out=$2 ;;
            esac
            shift 2
            ;;
        *) echo "$me: unknown argument: $1" >&2; usage ;;
    esac
done
[ -n "$from" ] || { echo "$me: --from is missing" >&2; usage; }
[ -n "$out" ] || { echo "$me: --out is missing" >&2; usage; }

die() {
    echo "$me: $*" >&2
    exit 1
}

[ -f "$from" ] || die "--from: $from is not a file"
field() {
    dpkg-deb -f "$from" "$1" 2>/dev/null || die "--from: $from is not a package dpkg-deb can read"
}
package=$(field Package)
[ "$package" = jollydv ] || die "--from: $from is ${package:-unnamed}, not jollydv"
version=$(field Version)
maintainer=$(field Maintainer)
[[ $version =~ ^[0-9][A-Za-z0-9.+~-]*$ ]] || die "--from: Version '$version' is not a Debian version"
[ -n "$maintainer" ] || die "--from: $from has no Maintainer"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
root=$stage/root
doc=$root/usr/share/doc/jdv
mkdir -p "$root/DEBIAN" "$doc"

if ! dpkg-deb --fsys-tarfile "$from" | tar -xOf - ./usr/share/doc/jollydv/copyright >"$doc/copyright" 2>/dev/null ||
    [ ! -s "$doc/copyright" ]; then
    die "--from: $from has no /usr/share/doc/jollydv/copyright"
fi
# Policy §12.7: the version has no Debian revision, so the package is native and its changelog is changelog.gz.
printf 'jdv (%s) noble; urgency=medium\n\n  * Transitional package: jdv is now called jollydv.\n\n -- %s  %s\n' \
    "$version" "$maintainer" "$(date -u -R)" | gzip -9n >"$doc/changelog.gz"

cat >"$root/DEBIAN/control" <<EOF
Package: jdv
Version: $version
Architecture: all
Section: oldlibs
Priority: optional
Depends: jollydv (>= $version)
Maintainer: $maintainer
Description: transitional package for jollydv
 The jdv package is now called jollydv. This package upgrades jdv to it.
 It can be removed once jollydv is installed.
EOF

# Upgrading the old jdv to this package keeps the old scripts from running with remove or purge. This one
# forgets jdv/openh264 on purge and leaves everything of jollydv's alone.
cat >"$root/DEBIAN/postrm" <<'EOF'
#!/bin/sh
# The transitional jdv's postrm: on purge, forget jdv's debconf answers.
set -e

if [ "$1" = purge ] && [ -e /usr/share/debconf/confmodule ]; then
    . /usr/share/debconf/confmodule
    db_purge
fi

exit 0
EOF

# Explicit modes, whatever the umask: directories 0755, files 0644, the postrm 0755.
find "$root" -type d -exec chmod 0755 {} +
find "$root" -type f -exec chmod 0644 {} +
chmod 0755 "$root/DEBIAN/postrm"
(cd "$root" && find usr -type f | LC_ALL=C sort | xargs -d '\n' md5sum >DEBIAN/md5sums)
chmod 0644 "$root/DEBIAN/md5sums"

name="jdv_${version}_all.deb"
dpkg-deb --root-owner-group -Zxz --build "$root" "$stage/$name" >&2
mkdir -p "$out"
mv "$stage/$name" "$out/$name"
printf '%s\n' "$out/$name"
