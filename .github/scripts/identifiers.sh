#!/usr/bin/env bash
# The identifier scan, which CI runs over the repository on every push and pull request.
#   identifiers.sh [DIR [ALLOWED]]   every file under DIR (default: the repository) but DIR/.git, with ALLOWED
#                                    (default: .github/scan-allowed) as the reviewed exceptions
# It finds account, organization, organizational unit and instance IDs, the ami-, vpc-, subnet-, sg-, vol- and eni-
# IDs, IPv4 addresses but 127.0.0.1 and 0.0.0.0, IPv6 addresses, UUIDs, e-mail addresses, ARNs, storage bucket URIs
# and cloud host names, in each file's content and in its path. A text is matched a second time with its line breaks
# removed, so a value wrapped across lines is found too. A file that isn't UTF-8 or holds a NUL is a `binary`
# finding, for a person to read, and is still scanned byte by byte.
# A finding prints as `<kind> <path>:<line>`, never the value; a path that holds one prints as `<redacted>`. ALLOWED's
# lines are `<path> <kind>` (`#` starts a comment; `*` in the path matches across `/`), each exempting the files it
# names from one kind, with a comment that says why; a path that holds a finding is never exempt. A line that exempts
# nothing is an `unused` finding.
# Exit 0 clean, 1 on a finding, 2 on an error: a missing or unreadable input, a link, a file over 8 MiB, a malformed
# line in ALLOWED. An error prints `<kind> <input>:0` (or `<allowed>:<line>`) and names no input.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
exec python3 -I - "${1:-$root}" "${2:-$root/.github/scan-allowed}" << 'EOF'
import re
import sys
from array import array
from bisect import bisect_right
from fnmatch import fnmatchcase
from ipaddress import AddressValueError, IPv6Address
from pathlib import Path

MAX_INPUT, MAX_SHOWN, MAX_TOTAL = 8 * 1024 * 1024, 100, 1000  # bytes a file; findings shown a file, and in all
PATTERNS = (
    ("account", r"\b[0-9]{12}\b"),
    ("organization", r"\bo-[a-z0-9]{10,32}\b"),
    ("ou", r"\bou-[a-z0-9]{4,32}-[a-z0-9]{8,32}\b"),
    ("instance", r"\bi-[0-9a-f]{8,17}\b"),
    *((kind, rf"\b{kind}-[0-9a-f]{{8,17}}\b") for kind in ("ami", "vpc", "subnet", "sg", "vol", "eni")),
    ("ipv4", r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b"),
    ("ipv6", r"(?<!\w)(?:[0-9a-f]{1,4}:[0-9a-f:.]{1,44}|::[0-9a-f][0-9a-f:.]{0,43})(?!\w)"),
    ("uuid", r"\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b"),
    ("email", r"(?<![a-z0-9._%+-])[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}"),
    ("arn", r"arn[:]aw[s]"),  # the brackets keep this file from matching itself
    ("s3", r"s3[:]//"),
    ("hostname", r"(?<![a-z0-9.-])(?:(?:[a-z0-9-]+\.)*amazonaws\.com\b|(?:[a-z0-9-]+\.)+internal\b|"
                 r"ip-(?:[0-9]+-){3}[0-9]+\b)"),
)
KINDS = {kind for kind, _ in PATTERNS} | {"binary"}
LOOPBACK_ANY = {"127.0.0.1", "0.0.0.0"}
WRAP = re.compile(r"(?<![ \t])[ \t]*[\r\n][ \t\r\n]*")


def fail(kind, where="<input>", line=0):
    print(f"{kind} {where}:{line}")
    sys.exit(2)


def views(text):
    """The text, then the text without its line breaks, each with the offsets of its characters in the text."""
    yield text, range(len(text))
    if "\r" in text or "\n" in text:
        positions, end = array("I"), 0
        for match in WRAP.finditer(text):
            positions.extend(range(end, match.start()))
            end = match.end()
        positions.extend(range(end, len(text)))
        yield WRAP.sub("", text), positions


def scan(raw):
    """Every finding in RAW, as (line, kind), in the order of their offsets."""
    text = raw.decode("latin-1")  # a lossless view of the bytes, never a fallback encoding
    starts = array("I", [0])
    starts.extend(m.end() for m in re.finditer(r"\r\n|\r|\n", text))
    found = set()
    try:
        raw.decode("utf-8")
    except UnicodeError as error:
        found.add((error.start, "binary"))
    if b"\0" in raw:
        found.add((raw.index(b"\0"), "binary"))
    for view, offsets in views(text):
        for kind, pattern in PATTERNS:
            bounded = r"\b" in pattern
            left, right = (r"(?<!\w)", r"(?!\w)") if kind == "ipv6" else (r"\b", r"\b")
            expression = pattern if isinstance(offsets, range) else pattern.replace(left, "").replace(right, "")
            left, right = (re.compile(edge, re.ASCII) for edge in (left, right))
            regex = re.compile(expression, re.IGNORECASE | re.ASCII)
            search = f"(?=({expression}))" if bounded or kind == "ipv6" else f"({expression})"
            for match in re.finditer(search, view, re.IGNORECASE | re.ASCII):
                start, end = match.span(1)
                if bounded or kind == "ipv6":
                    if not left.match(text, offsets[start]):
                        continue
                    while end > start:  # where a removed line break ended a greedy match, retry shorter
                        if right.match(text, offsets[end - 1] + 1) and regex.fullmatch(view, start, end):
                            break
                        end -= 1
                    else:
                        continue
                value = view[start:end]
                if kind == "ipv4" and value in LOOPBACK_ANY:
                    continue
                if kind == "ipv6":
                    before = text[max(0, offsets[start] - 2):offsets[start]]  # read before line breaks are joined
                    if before == "::" or (value.startswith("::") and re.fullmatch(r"\w\[", before, re.ASCII)):
                        continue
                    try:
                        IPv6Address(value.rstrip("."))
                    except AddressValueError:
                        if "::" not in value and value.count(":") < 7:
                            continue
                found.add((offsets[start], kind))
    return [(bisect_right(starts, offset), kind) for offset, kind in sorted(found)]


def files(directory, top):
    for child in sorted(directory.iterdir()):
        if not (top and child.name == ".git"):
            yield from (files(child, False) if child.is_dir() and not child.is_symlink() else (child,))


def main(root, allowed_path):
    root, allowed, used, shown, truncated, status = Path(root), {}, set(), [], False, 0
    try:
        if root.is_symlink() or not root.is_dir():
            fail("input_error")
        for number, line in enumerate(Path(allowed_path).read_text(encoding="utf-8").splitlines(), 1):
            fields = line.split("#", 1)[0].split()
            if fields and (len(fields) != 2 or fields[1] not in KINDS):
                fail("allowed_error", "<allowed>", number)
            if fields:
                allowed[tuple(fields)] = number
        for path in files(root, True):
            if path.is_symlink() or not path.is_file():
                fail("input_error")
            with path.open("rb") as source:
                raw = source.read(MAX_INPUT + 1)
            if len(raw) > MAX_INPUT:
                fail("too_large")
            name = path.relative_to(root).as_posix()
            named = scan(name.encode())
            label = name if not named and name.isprintable() else "<redacted>"
            findings = list(named)
            for line, kind in scan(raw):
                rule = next((key for key in allowed if key[1] == kind and label == name and fnmatchcase(name, key[0])),
                            None)
                if rule:
                    used.add(rule)
                else:
                    findings.append((line, kind))
            findings = list(dict.fromkeys(f"{kind} {label}:{line}" for line, kind in findings))
            limit = min(MAX_SHOWN, MAX_TOTAL - len(shown))
            truncated |= len(findings) > limit
            shown += findings[:limit]
            status = max(status, 1 if findings else 0)
    except Exception:  # fail()'s SystemExit isn't one
        fail("input_error")
    unused = [f"unused <allowed>:{number}" for key, number in allowed.items() if key not in used]
    for line in [*shown, *unused, *(["findings truncated"] if truncated else [])]:
        print(line)
    return 1 if status or unused else 0


sys.exit(main(*sys.argv[1:]))
EOF
