#!/usr/bin/env bash
# Builds release binaries and a manifest compatible with `accordcode update`
# and scripts/install.sh. Does not publish anything.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="${1:-$ROOT/dist}"
TARGETS="${ACCORDCODE_RELEASE_TARGETS:-}"
mkdir -p "$DIST"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n1)"
if [ -z "$TARGETS" ]; then
  HOST="$(rustc -vV | sed -n 's/^host: //p')"
  TARGETS="$HOST"
fi

python3 - "$DIST" "$VERSION" "$ROOT" <<'PY'
import json, os, shutil, subprocess, sys
dist, version, root = sys.argv[1], sys.argv[2], sys.argv[3]
manifest_path = os.path.join(dist, "manifest.json")
manifest = {"release_epoch": 1, "version": version, "notes": os.environ.get("ACCORDCODE_RELEASE_NOTES", ""), "targets": {}}
if os.path.exists(manifest_path):
    with open(manifest_path) as f:
        previous = json.load(f)
    if previous.get("version") == version and previous.get("release_epoch") == 1:
        manifest["targets"].update(previous["targets"])
targets = os.environ.get("ACCORDCODE_RELEASE_TARGETS", "").split()
if not targets:
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    targets = [line.split(": ", 1)[1].strip() for line in host.splitlines() if line.startswith("host: ")]
for target in targets:
    if os.environ.get("ACCORDCODE_SKIP_CARGO") != "1":
        subprocess.run(["cargo", "build", "--release", "--locked", "--target", target], cwd=root, check=True)
        binary = os.path.join(root, "target", target, "release", "accordcode")
    else:
        source = os.environ.get("ACCORDCODE_RELEASE_BINARY")
        if not source:
            raise SystemExit("ACCORDCODE_SKIP_CARGO=1 requires ACCORDCODE_RELEASE_BINARY")
        binary = source
    artifact = os.path.join(dist, f"accordcode-{version}-{target}")
    shutil.copy2(binary, artifact)
    data = open(artifact, "rb").read()
    import hashlib
    digest = hashlib.sha256(data).hexdigest()
    manifest["targets"][target] = {
        "url": os.environ.get("ACCORDCODE_RELEASE_BASE_URL", "").rstrip("/") + "/" + os.path.basename(artifact),
        "sha256": digest,
        "size": len(data),
    }
    print(f"{target}: {artifact} sha256={digest}")
with open(manifest_path, "w") as handle:
    json.dump(manifest, handle, indent=2)
    handle.write("\n")
with open(os.path.join(dist, f"manifest-{version}.json"), "w") as handle:
    json.dump(manifest, handle, indent=2)
    handle.write("\n")
print(f"Manifest written to {manifest_path}")
PY
