#!/usr/bin/env python3
"""Produce the embedded guest pin manifest from verified Debian apt metadata.

Build-time only; do not ship .debs or the Debian disk in this repository.
Inputs: official archived image, its SHA512 from official SHA512SUMS,
apt-get -s output calculated against the pristine image dpkg status, and
Debian signed cached indexes plus apt-downloaded .debs.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

INDEXES = (
    ("debian", "trixie"),
    ("debian", "trixie-updates"),
    ("debian-security", "trixie-security"),
)


def sha(path, algorithm="sha256"):
    with path.open("rb") as f:
        return hashlib.file_digest(f, algorithm).hexdigest()


def records(data):
    for stanza in data.decode("utf-8").split("\n\n"):
        fields = {}
        for line in stanza.splitlines():
            if line and not line[0].isspace() and ": " in line:
                k, v = line.split(": ", 1)
                fields[k] = v
        if all(k in fields for k in ("Package", "Version", "Architecture", "Filename", "Size", "SHA256")):
            yield fields


def verified_index(lists, archive, distro, gpg_home, keyring):
    prefix = f"deb.debian.org_{archive}_dists_{distro}"
    release = lists / (prefix + "_InRelease")
    subprocess.run(["gpg", "--homedir", str(gpg_home), "--batch", "--no-default-keyring",
                    "--keyring", str(keyring), "--verify", str(release)], check=True)
    raw = subprocess.check_output(["/usr/lib/apt/apt-helper", "cat-file",
                                   str(lists / (prefix + "_main_binary-arm64_Packages.lz4"))])
    signed = release.read_text()
    fingerprint = re.search(r"^\s+([0-9a-f]{64})\s+(\d+)\s+main/binary-arm64/Packages$", signed, re.M)
    if not fingerprint or len(raw) != int(fingerprint[2]) or hashlib.sha256(raw).hexdigest() != fingerprint[1]:
        raise ValueError(f"Package index does not match signed InRelease: {distro}")
    return raw


def selected(simulation):
    out = set()
    for line in simulation.read_text().splitlines():
        if not line.startswith("Inst "):
            continue
        match = re.match(r"^Inst (\S+)(?: \[[^]]+\])? \((\S+) .* \[(arm64|all)\]\)(?: \[[^]]*\])?$", line)
        if not match:
            raise ValueError(f"Unexpected apt selection: {line}")
        out.add((match[1].split(":")[0], match[2], match[3]))
    if not out:
        raise ValueError("Empty dependency closure")
    return out


def generate(args):
    expected = selected(args.simulation)
    candidates = {}
    with tempfile.TemporaryDirectory() as tmp:
        for archive, distro in INDEXES:
            raw = verified_index(args.lists, archive, distro, Path(tmp), args.keyring)
            for rec in records(raw):
                key = (rec["Package"], rec["Version"], rec["Architecture"])
                if key in expected:
                    candidates.setdefault(key, []).append((archive, rec))
    packages = []
    tar_sources = []
    found = set()
    for path in sorted(args.debs.glob("*.deb")):
        fields = subprocess.check_output(["dpkg-deb", "-f", str(path), "Package", "Version", "Architecture"], text=True)
        f = dict(line.split(": ", 1) for line in fields.strip().splitlines())
        key = (f["Package"], f["Version"], f["Architecture"])
        if key not in expected:
            continue
        digest, size = sha(path), path.stat().st_size
        matching = [(archive, rec) for archive, rec in candidates.get(key, ())
                    if rec["SHA256"] == digest and int(rec["Size"]) == size]
        if not matching:
            raise ValueError(f"Downloaded file not found in signed package index: {path.name}")
        archive, rec = matching[0]
        name = Path(rec["Filename"]).name
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.+_~-]*\.deb", name):
            raise ValueError("Unsafe filename in signed index")
        packages.append({"filename": name, "size": size, "sha256": digest,
                         "url": f"https://deb.debian.org/{archive}/{rec['Filename']}",
                         "fallback_url": f"https://snapshot.debian.org/file/{sha(path, 'sha1')}"})
        tar_sources.append((name, path))
        found.add(key)
    if found != expected or len(packages) != len(expected):
        raise ValueError(f"Dependency cache incomplete or duplicated: {expected - found}")
    if sha(args.image, "sha512") != args.image_sha512:
        raise ValueError("Archived Debian image checksum mismatch")
    packages.sort(key=lambda item: item["filename"])
    manifest = {"version": 1, "architecture": "arm64",
                "image": {"url": args.image_url, "size": args.image.stat().st_size,
                          "sha512": args.image_sha512},
                "packages": packages}
    args.output.write_text(json.dumps(manifest, indent=2) + "\n")
    if args.tar:
        with tarfile.open(args.tar, "w", format=tarfile.USTAR_FORMAT) as tf:
            for name, path in sorted(tar_sources):
                info = tarfile.TarInfo(name)
                info.type = tarfile.REGTYPE
                info.size = path.stat().st_size
                info.uid = info.gid = info.mtime = 0
                info.uname = info.gname = ""
                info.mode = 0o644
                with path.open("rb") as f:
                    tf.addfile(info, f)
    print(f"Verified {len(packages)} Debian package pins, {sum(x['size'] for x in packages)} bytes")


def main():
    p = argparse.ArgumentParser()
    for flag in ("lists", "debs", "simulation", "image", "output"):
        p.add_argument("--" + flag, type=Path, required=True)
    p.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    p.add_argument("--image-url", required=True)
    p.add_argument("--image-sha512", required=True)
    p.add_argument("--tar", type=Path)
    generate(p.parse_args())


if __name__ == "__main__":
    main()
