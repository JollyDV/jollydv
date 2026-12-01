# SPDX-License-Identifier: Apache-2.0
"""The Windows preview zip. Standard library only; run as `python3 -I`.
The scripts come from this directory, LICENSE.txt and NOTICE.txt from the repository's LICENSE and NOTICE, and the SHA-256 no file may have
(OpenH264 is never bundled: Cisco's condition 1) from ../src/openh264.rs's PIN unless --forbid-sha256 is
given. Every check runs before anything is written; a failure names its cause and leaves no zip. A link, an
unreadable folder, a name holding \\, : or a control character, and a folder in --licenses are refused (#1568).
The Virtual Display Driver: --vdd-dir holds exactly its four files,
each with the SHA-256 ../src/vdd.rs pins (--vdd-sha256 NAME=HEX replaces one pin, for tests only: it is refused unless
JDV_MAKE_ZIP_TEST=1, is not in --help, and a release job must never pass it), packed unmodified under
vdd/; vdd-LICENSE.txt beside this script, upstream's LICENSE with its pin, is licenses/virtual-display-driver-LICENSE.txt."""
import argparse
import hashlib
import os
import platform
import re
import stat
import sys
import zipfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
REPO = os.path.dirname(os.path.dirname(CRATE))
STAMP = (1980, 1, 1, 0, 0, 0)  # one fixed timestamp for every entry, the earliest a zip holds
VDD_FILES = ("MttVDD.inf", "MttVDD.dll", "mttvdd.cat", "vdd_settings.xml")  # src/vdd.rs's FILES, by name
VDD_LICENCE = "virtual-display-driver-LICENSE.txt"  # src/vdd.rs's LICENSE: vdd-LICENSE.txt's name in licenses/

README = """\
JollyDV for Windows {v}, an unsigned preview for Windows Server 2025

Copyright (C) 2026 the JollyDV authors
Free software under the Apache License, Version 2.0 (LICENSE.txt and
NOTICE.txt), with no warranty. Third-party licences are in licenses\\.

Source code: {repo}
Built from commit: {sha}
Built with: Python {py}, zlib {zlib}

Checking the download, before extracting: in PowerShell beside the zip, run
    Get-FileHash -Algorithm SHA256 .\\{stem}.zip
and compare the hash with the one the release's SHA256SUMS file gives for this
zip (case aside). If it differs, delete the zip and run nothing from it.
"""


class Refused(Exception):
    pass


def read(path, what):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError as e:
        raise Refused(f"{what}: cannot read {path}: {e.strerror}")


def plain(path, what):
    """`path` unless it is a link or (on Windows) any other reparse point, as `os.lstat` sees it."""
    try:
        st = os.lstat(path)
    except OSError as e:
        raise Refused(f"{what}: cannot read {path}: {e.strerror}")
    if stat.S_ISLNK(st.st_mode) or getattr(st, "st_file_attributes", 0) & 0x400:  # FILE_ATTRIBUTE_REPARSE_POINT
        raise Refused(f"{what}: {path} is a link; links are not packed")
    return st


def check_name(name, what):
    """Entry names are `/`-separated: a `\\`, `:` or control character would be another path on some host."""
    if any(c in "\\:" or ord(c) < 0x20 or ord(c) == 0x7F for c in name):
        raise Refused(f"{what}: {name!r} holds \\, : or a control character")


def walk_failed(e):
    raise Refused(f"--web-dir: cannot read {e.filename}: {e.strerror}")


def check_pe(name, data):
    """`MZ`, `PE\\0\\0` at e_lfanew (offset 0x3c), then the machine field, which must be x64."""
    off = int.from_bytes(data[0x3C:0x40], "little") if len(data) >= 0x40 and data[:2] == b"MZ" else None
    if off is None or data[off:off + 4] != b"PE\0\0" or len(data) < off + 6:
        raise Refused(f"--bin-dir: {name} is not a PE file")
    machine = int.from_bytes(data[off + 4:off + 6], "little")
    if machine != 0x8664:
        raise Refused(f"--bin-dir: {name} is for machine 0x{machine:04x}, not x64 (0x8664)")


def the_pin():
    path = os.path.join(CRATE, "src", "openh264.rs")
    text = read(path, "the OpenH264 pin").decode("utf-8", "replace")
    m = re.search(r'pub const PIN: Pin = Pin \{[^}]*?\bsha256:\s*"([0-9a-fA-F]{64})"', text)
    if not m:
        raise Refused(f"the OpenH264 pin: no PIN with a sha256 in {path}")
    return m.group(1).lower()


def vdd_pins(overrides):
    """The SHA-256 src/vdd.rs's text pins for each driver file and the licence, then --vdd-sha256's (the files' only)."""
    path = os.path.join(CRATE, "src", "vdd.rs")
    text = read(path, "the driver's pins").decode("utf-8", "replace")
    # rustfmt lays a PinnedFile out over several lines, so any whitespace may separate its two fields
    found = re.findall(r'PinnedFile\s*\{\s*name:\s*"([^"]+)",\s*sha256:\s*"([0-9a-fA-F]{64})",?\s*\}', text)
    for name in VDD_FILES + (VDD_LICENCE,):
        if [n for n, _ in found].count(name) != 1:
            raise Refused(f"the driver's pins: {path} does not pin {name} exactly once")
    pins = {name: sha.lower() for name, sha in found}
    for o in overrides or ():
        name, _, sha = o.partition("=")
        if name not in VDD_FILES or not re.fullmatch(r"[0-9a-fA-F]{64}", sha):
            raise Refused(f"--vdd-sha256: {o!r} is not NAME=HEX, a driver file's name and 64 hex digits")
        pins[name] = sha.lower()
    return pins


def vdd_sources(d):
    """--vdd-dir's four files as entries under vdd/: nothing else may be in it, and no link or folder."""
    try:
        found = sorted(os.listdir(d))
    except OSError as e:
        raise Refused(f"--vdd-dir: cannot read {d}: {e.strerror}")
    for f in found:
        mode = plain(os.path.join(d, f), "--vdd-dir").st_mode
        if stat.S_ISDIR(mode):
            raise Refused(f"--vdd-dir: {f} is a folder; --vdd-dir takes the four driver files only")
        if not stat.S_ISREG(mode):
            raise Refused(f"--vdd-dir: {f} is not a regular file")
        if f not in VDD_FILES:
            raise Refused(f"--vdd-dir: {f} is not one of the four driver files ({', '.join(VDD_FILES)})")
    for f in VDD_FILES:
        if f not in found:
            raise Refused(f"--vdd-dir: {f} is missing")
    return [("vdd/" + f, os.path.join(d, f), "--vdd-dir") for f in VDD_FILES]


def gather(a):
    """Every entry's name below the top folder and its bytes, after the checks."""
    if a.vdd_sha256 is not None and os.environ.get("JDV_MAKE_ZIP_TEST") != "1":
        raise Refused("--vdd-sha256 is for tests: set JDV_MAKE_ZIP_TEST=1")
    if not re.fullmatch(r"[0-9a-fA-F]{7,40}", a.sha):
        raise Refused(f"--sha: {a.sha!r} is not 7 to 40 hex digits")
    if not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z.+~-]*", a.version):
        raise Refused(f"--version: {a.version!r} is not a version")
    if a.forbid_sha256 is not None and not re.fullmatch(r"[0-9a-fA-F]{64}", a.forbid_sha256):
        raise Refused(f"--forbid-sha256: {a.forbid_sha256!r} is not 64 hex digits")
    forbidden = a.forbid_sha256.lower() if a.forbid_sha256 else the_pin()
    pins = vdd_pins(a.vdd_sha256)
    if not os.path.isfile(os.path.join(a.web_dir, "index.html")):
        raise Refused(f"--web-dir: {a.web_dir} holds no index.html")
    sources = [(exe, os.path.join(a.bin_dir, exe), "--bin-dir") for exe in ("jdvd.exe", "jdv-agent.exe", "jdv-setup.exe")]
    sources += [(s, os.path.join(HERE, s), "the scripts") for s in ("install.ps1", "uninstall.ps1")]
    sources.append(("LICENSE.txt", os.path.join(REPO, "LICENSE"), "LICENSE.txt"))
    sources.append(("NOTICE.txt", os.path.join(REPO, "NOTICE"), "NOTICE.txt"))
    for d, dirs, names in os.walk(a.web_dir, onerror=walk_failed):
        dirs.sort()
        for n in dirs:
            plain(os.path.join(d, n), "--web-dir")
        for n in names:
            if not stat.S_ISREG(plain(os.path.join(d, n), "--web-dir").st_mode):  # a FIFO would hang the read
                raise Refused(f"--web-dir: {os.path.join(d, n)} is not a regular file")
        rel = os.path.relpath(d, a.web_dir).replace(os.sep, "/")
        sources += [(("web" if rel == "." else "web/" + rel) + "/" + n, os.path.join(d, n), "--web-dir") for n in names]
    try:
        lic = sorted(os.listdir(a.licenses))
    except OSError as e:
        raise Refused(f"--licenses: cannot read {a.licenses}: {e.strerror}")
    for f in lic:
        mode = plain(os.path.join(a.licenses, f), "--licenses").st_mode
        if stat.S_ISDIR(mode):
            raise Refused(f"--licenses: {f} is a folder; --licenses takes files only")
        if not stat.S_ISREG(mode):
            raise Refused(f"--licenses: {f} is not a regular file")
        sources.append(("licenses/" + f, os.path.join(a.licenses, f), "--licenses"))
    sources.append(("licenses/third-party-licenses.txt", a.notices, "--notices"))
    sources += vdd_sources(a.vdd_dir)
    sources.append(("licenses/" + VDD_LICENCE, os.path.join(HERE, "vdd-LICENSE.txt"), "vdd-LICENSE.txt"))
    pinned = [("vdd/" + f, f"--vdd-dir: {f}", pins[f]) for f in VDD_FILES]
    pinned.append(("licenses/" + VDD_LICENCE, "package/vdd-LICENSE.txt", pins[VDD_LICENCE]))
    stem = f"jollydv_{a.version}_windows-x64-preview"
    py, z = platform.python_version(), zlib.ZLIB_RUNTIME_VERSION  # DEFLATE's bytes depend on the zlib build
    readme = README.format(v=a.version, repo=a.repository, sha=a.sha, stem=stem, py=py, zlib=z).replace("\n", "\r\n").encode()
    files = {"README-PREVIEW.txt": readme}
    for name, path, what in sources:
        check_name(name, what)
        if name in files:
            raise Refused(f"{what}: {name} is given twice")
        files[name] = read(path, what)
        if name.endswith(".exe"):
            check_pe(name, files[name])
    for name, data in files.items():
        if hashlib.sha256(data).hexdigest() == forbidden:
            raise Refused(f"{name} has the forbidden SHA-256 {forbidden} (OpenH264 is never bundled)")
    for name, what, pin in pinned:
        got = hashlib.sha256(files[name]).hexdigest()
        if got != pin:
            raise Refused(f"{what} has SHA-256 {got}, not its pin {pin}")
    return stem, files


def write(out_dir, stem, files):
    final = os.path.join(out_dir, stem + ".zip")
    tmp = final + ".partial"
    try:
        with zipfile.ZipFile(tmp, "w") as z:
            for name in sorted(files):
                info = zipfile.ZipInfo(f"{stem}/{name}", STAMP)
                info.create_system, info.external_attr = 0, 0  # the same bytes on every host
                info.compress_type = zipfile.ZIP_DEFLATED
                z.writestr(info, files[name], compresslevel=9)
        with open(tmp, "rb") as f:
            digest = hashlib.sha256(f.read()).hexdigest()
        os.replace(tmp, final)
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)
    return f"{digest}  {stem}.zip"


def main():
    p = argparse.ArgumentParser(description="Build the JollyDV for Windows preview zip.")
    for flag in ("--bin-dir", "--web-dir", "--notices", "--licenses", "--vdd-dir", "--version", "--sha", "--repository", "--out"):
        p.add_argument(flag, required=True)
    p.add_argument("--vdd-sha256", action="append", metavar="NAME=HEX", help=argparse.SUPPRESS)
    p.add_argument("--forbid-sha256", help="the SHA-256 no file may have (default: the pin in src/openh264.rs)")
    a = p.parse_args()
    try:
        line = write(a.out, *gather(a))
    except (Refused, OSError) as e:
        print(f"make-zip.py: {e}; no zip written", file=sys.stderr)
        return 1
    print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
