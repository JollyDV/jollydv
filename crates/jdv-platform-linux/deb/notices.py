#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Third-party licence texts for the package: those of what the binaries and the web bundle link in.

Usage: python3 -I notices.py [--no-versions] [--target TRIPLE] [--package NAME]... <tree> <output file>. --target
(default x86_64-unknown-linux-gnu) goes to `cargo metadata --filter-platform`; each --package names a root (default
jdvd, jdv-agent and jdv-cli). With --no-versions a package's heading holds its
name and no version; the rest is the same. A package with no top-level licence file takes
notices-extra/<name>.txt, next to this script; without one the run fails, naming every such package. After a package's
own text comes notices-extra/<name>.bundled.txt, when there is one: the licence of code the package bundles
(libopus in opusic-sys, for one). It never stands in for the package's own text.
"""

import json
import os
import subprocess
import sys

ROOTS = ("jdvd", "jdv-agent", "jdv-cli")
TARGET = "x86_64-unknown-linux-gnu"
PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE")
EXTRA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "notices-extra")
RULE = "=" * 78


def fail(msg):
    sys.stderr.write("notices.py: " + msg + "\n")
    sys.exit(1)


def cargo_packages(tree, target=TARGET, roots=ROOTS):
    """(name, version, licence, dir) for each non-workspace package the roots reach by normal dependencies."""
    cmd = ["cargo", "metadata", "--format-version", "1", "--locked",
           "--filter-platform", target]
    run = subprocess.run(cmd, cwd=tree, stdout=subprocess.PIPE)
    if run.returncode != 0:
        fail("cargo metadata failed")
    meta = json.loads(run.stdout)
    pkgs = {p["id"]: p for p in meta["packages"]}
    members = set(meta["workspace_members"])
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i in members if pkgs[i]["name"] in roots]
    if len(todo) != len(roots):
        fail("cargo metadata lacks one of " + ", ".join(roots))
    seen = set()
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k.get("kind") is None for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    out = []
    for i in seen - members:
        p = pkgs[i]
        out.append((p["name"], p["version"], p.get("license") or "", os.path.dirname(p["manifest_path"])))
    return out


def npm_packages(tree):
    """(name, version, licence, dir) for each non-dev package in web/package-lock.json."""
    web = os.path.join(tree, "web")
    with open(os.path.join(web, "package-lock.json"), encoding="utf-8") as f:
        lock = json.load(f)
    out = []
    for key, p in lock.get("packages", {}).items():
        if not key or p.get("dev"):
            continue
        name = p.get("name") or key.rsplit("node_modules/", 1)[-1]
        out.append((name, p.get("version", ""), p.get("license") or "", os.path.join(web, key)))
    return out


def licence_files(src):
    """Sorted top-level licence file names in `src` (none if it doesn't exist)."""
    if not os.path.isdir(src):
        return []
    names = []
    for n in os.listdir(src):
        u = n.upper()
        if (u.startswith(PREFIXES) or u == "UNLICENSE") and os.path.isfile(os.path.join(src, n)):
            names.append(n)
    return sorted(names)


def read(path):
    with open(path, "rb") as f:
        return f.read().decode("utf-8", "replace").rstrip() + "\n"


def main():
    args = sys.argv[1:]
    versions = "--no-versions" not in args
    args = [a for a in args if a != "--no-versions"]
    target, roots, rest = TARGET, [], []
    while args:
        a = args.pop(0)
        if a in ("--target", "--package"):
            if not args:
                fail(a + " needs a value")
            v = args.pop(0)
            if a == "--target":
                target = v
            else:
                roots.append(v)
        else:
            rest.append(a)
    if len(rest) != 2:
        fail("usage: notices.py [--no-versions] [--target TRIPLE] [--package NAME]... <tree> <output file>")
    tree, output = rest
    pkgs = sorted(set(cargo_packages(tree, target, tuple(roots) or ROOTS) + npm_packages(tree)))
    parts = ["Third-party licences for JollyDV\n"]
    missing = []
    for name, version, licence, src in pkgs:
        head = "%s %s" % (name, version) if versions else name
        parts.append("%s\n%s\nLicense: %s\n" % (RULE, head, licence or "(not declared)"))
        files = licence_files(src)
        extra = os.path.join(EXTRA, name + ".txt")
        if files:
            for n in files:
                parts.append("\n--- %s ---\n\n%s" % (n, read(os.path.join(src, n))))
        elif os.path.isfile(extra):
            parts.append("\n--- notices-extra/%s.txt ---\n\n%s" % (name, read(extra)))
        else:
            missing.append("%s %s" % (name, version))
        bundled = os.path.join(EXTRA, name + ".bundled.txt")
        if os.path.isfile(bundled):
            parts.append("\n--- notices-extra/%s.bundled.txt ---\n\n%s" % (name, read(bundled)))
    if missing:
        fail("no licence file, and no notices-extra/<name>.txt, for:\n  " + "\n  ".join(missing))
    with open(output, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(parts))


if __name__ == "__main__":
    main()
