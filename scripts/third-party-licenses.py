#!/usr/bin/env python3
"""The licenses of the Rust crates compiled into TuxVitals, as one text file.

TuxVitals links them into its programs, and their licenses (MIT, Apache-2.0
and the like) ask that their text goes along. Reads the crates from Cargo's
own sources, so it needs no network once they are fetched.

Usage: third-party-licenses.py <Cargo.toml> <output> [<cargo>]
"""

import json
import pathlib
import subprocess
import sys

NAMES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def linked_crates(metadata):
    """The crates of the workspace's programs, without build and test tools."""
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    todo, seen = list(metadata["workspace_members"]), set()
    while todo:
        crate = todo.pop()
        if crate in seen:
            continue
        seen.add(crate)
        for dep in nodes[crate]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    crates = (packages[c] for c in seen)
    return sorted(
        (c for c in crates if c["source"]), key=lambda c: (c["name"], c["version"])
    )


def license_texts(crate):
    folder = pathlib.Path(crate["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.name.upper().startswith(NAMES))
    return [f.read_text("utf-8", "replace").strip() for f in files if f.is_file()]


def host(cargo):
    """This machine's target: only its crates are fetched, and linked in."""
    about = subprocess.check_output([cargo, "-vV"], text=True)
    return next(
        line.split()[1] for line in about.splitlines() if line.startswith("host:")
    )


def main():
    manifest, output = sys.argv[1:3]
    cargo = sys.argv[3] if len(sys.argv) > 3 else "cargo"
    metadata = json.loads(
        subprocess.check_output(
            [cargo, "metadata", "--locked", "--format-version", "1",
             "--filter-platform", host(cargo), "--manifest-path", manifest]
        )
    )
    # Many crates share a text word for word: each is printed once.
    users = {}
    lines = [
        "TuxVitals is licensed under the GPL, version 3 or later.",
        "Its programs contain these Rust crates, under their own licenses:",
        "",
    ]
    for crate in linked_crates(metadata):
        name = f"{crate['name']} {crate['version']}"
        lines.append(f"  {name}: {crate['license'] or 'see its text below'}")
        texts = license_texts(crate)
        if not texts:
            sys.exit(f"{name} comes without a license text: add it by hand")
        for text in texts:
            users.setdefault(text, []).append(name)
    for text, names in users.items():
        lines += ["", "=" * 78, ", ".join(names), "-" * 78, "", text]
    pathlib.Path(output).write_text("\n".join(lines) + "\n", "utf-8")


if __name__ == "__main__":
    main()
