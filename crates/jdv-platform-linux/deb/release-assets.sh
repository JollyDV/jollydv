#!/usr/bin/env bash
# release-assets.sh OUT TRANS ZIP DEST: copies the release's three files into DEST under the names the GitHub Release
# keeps, and writes DEST/SHA256SUMS over them (release.yml).
# OUT and TRANS each hold exactly one .deb (jollydv's and the transitional jdv's), ZIP exactly one .zip. GitHub
# Releases rewrites a `~` in an asset's name (to `.`), so a package's Debian `~` becomes `-` in its asset name: the
# beta's jollydv_0.2.0~beta.1_amd64.deb is the asset jollydv_0.2.0-beta.1_amd64.deb, the tag's and the zip's form.
# The bytes are unchanged, and dpkg reads the version from the package, never from its file name (#2351).
set -euo pipefail
me=$(basename "$0")
die() { echo "$me: $*" >&2; exit 1; }
[ $# = 4 ] || { echo "usage: $me OUT TRANS ZIP DEST" >&2; exit 2; }
dest=$4
[ ! -e "$dest/SHA256SUMS" ] || die "$dest already holds a SHA256SUMS"

# The one file in $1 matching $2, else a failure naming the folder.
only() {
    local found=() f
    for f in "$1"/*; do [ -f "$f" ] && found+=("$f"); done
    # shellcheck disable=SC2053 # $2 is a glob on purpose ('*.deb', '*.zip')
    [ "${#found[@]}" = 1 ] && [[ ${found[0]##*/} == $2 ]] || die "$1 does not hold exactly one $2 file"
    printf '%s\n' "${found[0]}"
}
# One assignment each, so a refusal inside a command substitution stops the script (set -e).
deb=$(only "$1" '*.deb')
trans=$(only "$2" '*.deb')
zip=$(only "$3" '*.zip')
files=("$deb" "$trans" "$zip")
mkdir -p "$dest"
for f in "${files[@]}"; do
    name=${f##*/}
    name=${name//\~/-}
    [[ $name =~ ^[A-Za-z0-9._-]+$ ]] || die "$name: an asset name GitHub would rewrite"
    cp -- "$f" "$dest/$name"
done
(cd "$dest" && sha256sum -- *.deb *.zip >SHA256SUMS && cat SHA256SUMS)
