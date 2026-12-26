#!/usr/bin/env python3
"""The one licence file of a box: licenses.py VERSION [LEGAL_INFO_DIR [RUST_FILE]]. Needs cargo-about.
licenses.py rust > RUST_FILE: the slow part, that needs nothing else."""
import csv, hashlib, pathlib, subprocess, sys

version = sys.argv[1]
legal = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
repo = pathlib.Path(__file__).resolve().parents[2]


def rust():
    return subprocess.run(
        ["cargo", "about", "generate", "--workspace", "--locked", "--fail",
         "-c", ".github/about.toml", ".github/about.hbs"],
        cwd=repo, check=True, stdout=subprocess.PIPE, text=True).stdout


if version == "rust":
    print(rust(), end="")
    sys.exit()
about = pathlib.Path(sys.argv[3]).read_text() if len(sys.argv) > 3 else rust()

rows = list(csv.DictReader((legal / "manifest.csv").open())) if legal else []
toolchain = next((r["VERSION"] for r in rows if r["PACKAGE"] == "toolchain-external-bootlin"), "")

print(f"""Fliks Box {version}

This device runs free software. The licence texts are below.
Sources of this version: https://github.com/fliks-app/fliks-os/releases/tag/v{version}
C library and compiler runtime: Bootlin toolchain aarch64 glibc bleeding-edge {toolchain}
Their sources: https://toolchains.bootlin.com/downloads/releases/sources/
The Raspberry Pi and Wi-Fi firmware are not free software; their terms are below.

=== Fliks TV (AGPL-3.0) ===
""")
print((repo / "LICENSE").read_text())
print("=== Figtree font (OFL-1.1) ===\n")
print((repo / "crates/tv/ui/fonts/OFL.txt").read_text())
print("=== Rust libraries ===\n")
print(about)

if legal:
    print("=== System components ===\n")
    for r in rows:
        print(f"{r['PACKAGE']} {r['VERSION']}: {r['LICENSE']}")
    seen = set()
    for f in sorted((legal / "licenses").rglob("*")):
        if not f.is_file():
            continue
        data = f.read_bytes()
        digest = hashlib.sha256(data).digest()
        if digest not in seen:
            seen.add(digest)
            print(f"\n--- {f.relative_to(legal / 'licenses')} ---\n")
            print(data.decode(errors="replace"))
