#!/usr/bin/env python3
"""Prints the licences of the Rust packages that are built into winmac, with their texts.

Their licences (MIT, Apache-2.0, BSD and others) ask for the notice to come with the program.
"""
import json
import subprocess
import sys
from pathlib import Path

meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--locked"]))
used, todo = set(), [p["id"] for p in meta["packages"] if p["name"] == "winmac"]
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
while todo:
    at = todo.pop()
    if at in used:
        continue
    used.add(at)
    todo += [d["pkg"] for d in nodes[at]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
packages = sorted((p for p in meta["packages"] if p["id"] in used and p["source"]), key=lambda p: (p["name"], p["version"]))
if not packages:
    sys.exit("no packages found")
texts: dict[str, list[str]] = {}
print("Rust packages that are built into WinMac, and their licences.\n")
for p in packages:
    print(f"{p['name']} {p['version']}: {p['license'] or 'see its text below'}")
    for file in sorted(Path(p["manifest_path"]).parent.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")):
            text = file.read_text(errors="replace").strip()
            texts.setdefault(text, []).append(f"{p['name']} {p['version']} ({file.name})")
for text, names in texts.items():
    print("\n" + "=" * 100 + "\n" + ", ".join(names) + "\n\n" + text)
