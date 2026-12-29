#!/usr/bin/env python3
"""Check the exact packaged native and firmware files against their manifest."""
import argparse
import hashlib
import json
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("main", type=Path)
parser.add_argument("--headless-jack-shim", action="store_true")
args = parser.parse_args()
root = args.main
manifest = root / "assets/third-party-licenses/manifest"
firmware = root / "assets/qemu-data"
def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()
def check_files(path, expected):
    actual = {f.relative_to(path).as_posix() for f in path.rglob("*") if f.is_file()}
    if actual != set(expected):
        raise SystemExit(f"Payload mismatch {path}: missing {set(expected)-actual}; extra {actual-set(expected)}")
    for name, sha in expected.items():
        if digest(path / name) != sha:
            raise SystemExit(f"Payload digest mismatch: {name}")
for abi in ("arm64-v8a", "x86_64"):
    data = json.loads((manifest / f"{abi}.json").read_text())
    if data["abi"] != abi:
        raise SystemExit(f"Wrong payload ABI {abi}")
    entries = {entry["file"]: entry for entry in data["files"]}
    check_files(root / "jniLibs" / abi, {name: entry["sha256"] for name, entry in entries.items()})
    check_files(firmware, data["assets"])
    if args.headless_jack_shim:
        shim = entries.get("libjack.so.0.so", {})
        if ("headless_shim" not in data or shim.get("license") != "MIT" or shim.get("needed") != []
            or any(name.startswith("libdb-18.") for name in entries)):
            raise SystemExit(f"Headless payload verification failed: {abi}")
    print(f"{abi}: {len(entries)} native binaries and {len(data['assets'])} firmware/data files verified")
