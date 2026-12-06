#!/bin/sh
# jdv-openh264 enable|disable|status: fetches Cisco's prebuilt OpenH264 to where jdvd and the agent look for it,
# checked against the pinned SHA-256, or removes it. It is fetched only by the admin's choice, never bundled.
# The package's postinst runs it only when no session is live; it doesn't look for sessions itself.
set -eu

me=jdv-openh264
# Cisco's download host and build.
URL=https://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.8.so.bz2
# SHA-256 of the decompressed .so: OPENH264_SHA256 in jdvd's capability.rs.
SHA256=2f0cde7c6a6abcf5cae76942894ea42897fa677bce4ed6c91a24dd1b041d5f04
# The OPENH264 path in jdv-agent's main.rs, and jdvd's default --openh264-path.
TARGET=/usr/lib/jdv/libopenh264.so
# The most bytes the decompressed library may have (4 MiB); the download is capped at the same.
MAX=4194304

usage() {
    echo "usage: $me enable|disable|status (run by the jollydv package: use dpkg-reconfigure jollydv, with no session" \
        "open, to turn OpenH264 on or off; don't run this by hand)" >&2
    exit 2
}

die() {
    echo "$me: $*" >&2
    exit 1
}

# Prints the SHA-256 of file $1.
sha256() {
    h=$(sha256sum <"$1")
    echo "${h%% *}"
}

matches() {
    [ -f "$TARGET" ] && [ "$(sha256 "$TARGET")" = "$SHA256" ]
}

# `enable`. Not named enable: that is a bash builtin, and shellcheck rejects the name in sh (SC3044).
fetch_lib() {
    if matches; then
        echo "$me: $TARGET already matches the pinned SHA-256"
        return
    fi
    dir=${TARGET%/*}
    bz='' so=''
    trap 'rm -f ${bz:+"$bz"} ${so:+"$so"}' EXIT
    trap 'exit 1' HUP INT TERM
    bz=$(mktemp "$dir/.libopenh264.bz2.XXXXXX") || die "can't make a temporary file in $dir"
    so=$(mktemp "$dir/.libopenh264.so.XXXXXX") || die "can't make a temporary file in $dir"
    curl --fail --silent --show-error --location --proto =https --proto-redir =https --max-time 120 \
        --max-filesize "$MAX" "$URL" >"$bz" || die "download of $URL failed"
    # Decompress at most one byte past the cap, so a larger stream is refused without being written out whole.
    bunzip2 <"$bz" 2>/dev/null | head -c $((MAX + 1)) >"$so"
    [ "$(wc -c <"$so")" -le "$MAX" ] || die "the decompressed library is over $MAX bytes; $TARGET left as it was"
    bunzip2 -t <"$bz" 2>/dev/null || die "$URL is not a valid bz2 file"
    got=$(sha256 "$so")
    [ "$got" = "$SHA256" ] || die "SHA-256 mismatch: got $got, pinned $SHA256; $TARGET left as it was"
    chmod 0644 "$so"
    # mktemp's file belongs to the caller; as root, make sure of root:root whatever the directory's group.
    if [ "$(id -u)" = 0 ]; then chown root:root "$so"; fi
    mv -f "$so" "$TARGET"
    echo "$me: installed $TARGET (OpenH264 Video Codec provided by Cisco Systems, Inc.)"
}

[ $# -eq 1 ] || usage
case $1 in
    enable) fetch_lib ;;
    disable) rm -f "$TARGET" ;;
    status) if matches; then echo on; else echo off; fi ;;
    *) usage ;;
esac
