#!/usr/bin/env bash
# lint-deb.sh [--no-control] DEB: lintian on a built package, failing on any tag at error or warning level
# that isn't overridden. The overrides travel in the package, at /usr/share/lintian/overrides/jollydv.
# Then, for a package named jollydv, the audio fields (libpulse0, and a sound server only recommended); --no-control
# skips them, for the stub-built packages.
set -euo pipefail

me=lint-deb.sh
control=1
if [ "${1:-}" = "--no-control" ]; then
    control=0
    shift
fi
[ $# -eq 1 ] || { echo "usage: $me [--no-control] DEB" >&2; exit 2; }
command -v lintian >/dev/null || { echo "$me: lintian is missing (apt-get install lintian)" >&2; exit 2; }
deb=$1
lintian --fail-on error,warning --no-tag-display-limit "$deb"
[ "$control" = 1 ] || exit 0
[ "$(dpkg-deb -f "$deb" Package)" = jollydv ] || exit 0

# entries FIELD: the field's comma-separated entries, one per line, versions and architectures dropped, alternatives
# written "a | b".
entries() {
    dpkg-deb -f "$deb" "$1" 2>/dev/null | tr '\n' ' ' | tr ',' '\n' |
        sed -e 's/([^)]*)//g' -e 's/:[a-z0-9]*//g' -e 's/ *| */ | /g' -e 's/  */ /g' -e 's/^ //' -e 's/ $//' |
        grep -v '^$' || true
}

fail=0
bad() { echo "$me: $1: $2" >&2; fail=1; }
alt='pipewire-pulse | pulseaudio'

entries Depends | tr '|' '\n' | sed 's/^ *//;s/ *$//' | grep -q '^libpulse0' ||
    bad Depends "no libpulse0 package"
[ "$(entries Recommends | grep -cxF "$alt")" = 1 ] ||
    bad Recommends "missing '$alt' as one alternative"
for f in Depends Recommends Conflicts Breaks Replaces; do
    hit=$(entries "$f" | grep -vxF "$alt" | tr '|' '\n' | sed 's/^ *//;s/ *$//' |
        grep -xE 'pipewire-audio|pipewire|pipewire-pulse|pulseaudio' | tr '\n' ' ' || true)
    [ -z "$hit" ] || bad "$f" "names $hit outside '$alt'"
done
exit "$fail"
