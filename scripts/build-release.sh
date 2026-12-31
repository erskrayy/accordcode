#!/usr/bin/env bash
# Legacy standalone CLI artifacts and manifest. For the matched Linux
# Desktop+CLI installer use scripts/package-linux.sh instead. No publishing.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="${1:-$ROOT/dist}"

python3 - "$DIST" "$ROOT" <<'PYBUILD'
import hashlib, ipaddress, json, os, pathlib, re, shutil, subprocess, sys, tempfile, tomllib
dist, root = map(pathlib.Path, sys.argv[1:])
workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
version = workspace["package"]["version"]
epoch = workspace["metadata"]["accordcode"]["release_epoch"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or epoch != 1:
    raise SystemExit("Invalid release identity")
base = os.environ.get("ACCORDCODE_RELEASE_BASE_URL", "").rstrip("/")
# A manifest must never silently point at /accordcode-... (the old default).
# A real tag has a known canonical release URL; QA or local HTTP fixtures
# must explicitly supply the URL they will actually use.
if not base:
    try:
        tag = subprocess.check_output(
            ["git", "describe", "--tags", "--exact-match", "HEAD"], cwd=root,
            stderr=subprocess.DEVNULL, text=True).strip()
        subprocess.run(["git", "diff", "--quiet", "HEAD", "--"], cwd=root, check=True)
    except (OSError, subprocess.SubprocessError):
        tag = ""
    if tag != "v" + version:
        raise SystemExit("Set ACCORDCODE_RELEASE_BASE_URL to an HTTPS or loopback HTTP artifact directory")
    base = "https://github.com/erskrayy/accordcode/releases/download/" + tag
import urllib.parse
try:
    parsed = urllib.parse.urlsplit(base)
    host = parsed.hostname
    _ = parsed.port
    if not host or parsed.username is not None or parsed.password is not None or parsed.query or parsed.fragment:
        raise ValueError
    if parsed.scheme != "https" and not (
        parsed.scheme == "http" and (host.lower() == "localhost" or ipaddress.ip_address(host).is_loopback)
    ):
        raise ValueError
except ValueError:
    raise SystemExit("Invalid release base URL")
dist.mkdir(parents=True, exist_ok=True)
manifest_path = dist / "manifest.json"
manifest = {"release_epoch": epoch, "version": version,
            "notes": os.environ.get("ACCORDCODE_RELEASE_NOTES", ""), "targets": {}}

# Retain a prior target only when the exact local artifact still verifies
# and its advertised URL belongs to this same release directory.
def info(path, url):
    size = path.stat().st_size
    if not 0 < size <= 134217728:
        raise ValueError("standalone artifact exceeds size limit")
    with path.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    return {"url": url, "sha256": digest, "size": size}

def target_ok(target):
    return bool(re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_-]*", target)) and "-" in target

if manifest_path.is_file():
    try:
        previous = json.loads(manifest_path.read_text())
        if previous.get("version") == version and previous.get("release_epoch") == epoch:
            for target, entry in previous["targets"].items():
                if target_ok(target):
                    artifact = dist / f"accordcode-{version}-{target}"
                    if artifact.is_file() and not artifact.is_symlink() and info(artifact, base + "/" + artifact.name) == entry:
                        manifest["targets"][target] = entry
    except (ValueError, KeyError, TypeError, OSError):
        # A stale/malformed local compatibility manifest cannot contaminate
        # the new build. Rebuild the requested targets.
        manifest["targets"].clear()

targets = os.environ.get("ACCORDCODE_RELEASE_TARGETS", "").split()
if not targets:
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    targets = [line.split(": ", 1)[1].strip() for line in host.splitlines() if line.startswith("host: ")]
if not targets or any(not target_ok(target) for target in targets):
    raise SystemExit("Invalid release target")
# Stage all requested artifacts before replacing existing outputs.
with tempfile.TemporaryDirectory(prefix=".release-", dir=dist) as work:
    stage = pathlib.Path(work)
    outputs = []
    for target in dict.fromkeys(targets):
        if os.environ.get("ACCORDCODE_SKIP_CARGO") != "1":
            subprocess.run(["cargo", "build", "--release", "--locked", "--target", target], cwd=root, check=True)
            binary = root / "target" / target / "release" / ("accordcode.exe" if "windows" in target else "accordcode")
        else:
            source = os.environ.get("ACCORDCODE_RELEASE_BINARY")
            if not source:
                raise SystemExit("ACCORDCODE_SKIP_CARGO=1 requires ACCORDCODE_RELEASE_BINARY")
            binary = pathlib.Path(source)
        name = f"accordcode-{version}-{target}"
        built = stage / name
        shutil.copy2(binary, built)
        manifest["targets"][target] = info(built, base + "/" + name)
        outputs.append(built)
        print(f"{target}: {name} sha256={manifest['targets'][target]['sha256']}")
    payload = json.dumps(manifest, indent=2) + "\n"
    for name in ("manifest.json", f"manifest-{version}.json"):
        path = stage / name
        path.write_text(payload)
        outputs.append(path)
    for path in outputs:
        os.replace(path, dist / path.name)
print(f"Manifest written to {manifest_path}")
PYBUILD
