"""Writes THIRD-PARTY.txt: every crate a release build contains, with its licence and its licence
files' text, from `cargo metadata` and the crates' own folders. Standard library only.

    python3 tools/third_party.py <target triple> > THIRD-PARTY.txt
"""
import json
import os
import subprocess
import sys

target = sys.argv[1]
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
# Every program of the workspace: the library and the window.
roots = [p["id"] for p in meta["packages"] if p["source"] is None]

# Normal (not dev or build-only) dependencies reachable from the root.
used, todo = set(), list(roots)
while todo:
    pid = todo.pop()
    for dep in nodes[pid]["deps"]:
        kinds = {k["kind"] for k in dep["dep_kinds"]}
        if None in kinds and dep["pkg"] not in used and packages[dep["pkg"]]["source"] is not None:
            used.add(dep["pkg"])
            todo.append(dep["pkg"])

out = ["Third-party software in this build of nix-native.\n"]
for p in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    out.append("=" * 78)
    out.append(f"{p['name']} {p['version']}  ({p.get('license') or 'see files'})")
    if p.get("repository"):
        out.append(p["repository"])
    folder = os.path.dirname(p["manifest_path"])
    names = sorted(f for f in os.listdir(folder)
                   if f.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
    for f in names:
        path = os.path.join(folder, f)
        if os.path.isfile(path):
            out.append(f"--- {f}")
            with open(path, encoding="utf-8", errors="replace") as fh:
                out.append(fh.read().rstrip())
    if not names:
        out.append("(no licence file in the crate; licence as stated above)")
sys.stdout.buffer.write(("\n".join(out) + "\n").encode("utf-8"))
