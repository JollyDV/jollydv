#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The Windows preview zip from built binaries, as a release makes it: release.yml's job `linux` and windows.yml's job
# `roundtrip-zip` both run this, so the zip the round trip installs is laid out as the released one.
#   build-zip.sh --bin-dir DIR --version LABEL --sha SHA --repository URL --out DIR
# Run it from the repository's root on Linux, after web/dist and web/node_modules exist (notices.py reads the npm
# packages' licences), with cargo, python3, curl, unzip and sha256sum on PATH. It writes the notices, Cisco's
# OpenH264 licence and the Virtual Display Driver's four files, checked against src/vdd.rs's pin, then make-zip.py
# packs them with the binaries.
set -euo pipefail

bin='' version='' sha='' repository='' out=''
while [ $# -gt 0 ]; do
  case $1 in
    --bin-dir | --version | --sha | --repository | --out)
      [ $# -ge 2 ] || { echo "build-zip.sh: $1 needs a value" >&2; exit 2; }
      v=${1#--}; v=${v%-dir}; printf -v "$v" '%s' "$2"; shift 2 ;;
    *) echo "build-zip.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
for v in bin version sha repository out; do
  [ -n "${!v}" ] || { echo "build-zip.sh: --${v/bin/bin-dir} is required" >&2; exit 2; }
done

w=$(mktemp -d) && trap 'rm -rf "$w"' EXIT
mkdir -p "$w/licenses" "$w/vdd" "$w/dl" "$out"
python3 -I crates/jdv-platform-linux/deb/notices.py --target x86_64-pc-windows-msvc --package jdvd \
  --package jdv-agent --package jdv-platform-win-setup . "$w/notices.txt"
cp crates/jdv-platform-linux/deb/openh264-BINARY_LICENSE.txt "$w/licenses/" # Cisco's text, from the tree
# The driver's release zip, checked against src/vdd.rs's pin, then SignedDrivers/x86/VDD's four files.
rs=crates/jdv-platform-win-setup/src/vdd.rs
rel=$(sed -n 's/^pub const RELEASE: &str = "\([0-9.]*\)";$/\1/p' "$rs")
pin=$(awk '/^pub const UPSTREAM_ZIP_SHA256/ { getline; gsub(/[ ";]/, ""); print; exit }' "$rs")
[[ $rel =~ ^[0-9.]+$ && $pin =~ ^[0-9a-f]{64}$ ]] || { echo "::error::no release or pin in $rs"; exit 1; }
name=VDD.Control.$rel.zip
curl -sSfL --retry 3 -o "$w/dl/$name" \
  "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/$rel/$name"
echo "$pin  $w/dl/$name" | sha256sum -c -
unzip -q -j "$w/dl/$name" 'SignedDrivers/x86/VDD/*' -d "$w/vdd"
python3 -I crates/jdv-platform-win-setup/package/make-zip.py --bin-dir "$bin" --web-dir web/dist \
  --notices "$w/notices.txt" --licenses "$w/licenses" --vdd-dir "$w/vdd" --version "$version" \
  --sha "$sha" --repository "$repository" --out "$out"
