#!/usr/bin/env bash
# Package the matched Linux CLI and desktop without fetching a release.
set -euo pipefail
out="$(realpath -m "${1:-dist}")"
cd "$(dirname "$0")/.."
git diff --quiet HEAD -- || { echo "Commit changes before packaging" >&2; exit 1; }
cargo build --release --locked --bin accordcode
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
name="AccordCode-$version-linux-$(uname -m)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out" "$tmp/$name"
git archive HEAD Cargo.toml desktop/{desktop,native_clients,native_rpc,update_check}.py \
    assets/accordcode-logo.{png,svg} scripts/install.sh LICENSE | tar -xf - -C "$tmp/$name"
git rev-parse HEAD > "$tmp/$name/revision"
install -m755 target/release/accordcode "$tmp/$name/"
cd "$tmp/$name"
sha256sum accordcode revision Cargo.toml desktop/*.py assets/* scripts/install.sh >SHA256SUMS
cat > install.sh <<'INSTALL'
#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
sha256sum --strict --quiet -c SHA256SUMS
exec bash scripts/install.sh --bundle "$PWD" "$@"
INSTALL
chmod +x install.sh
tar -czf "$out/$name.tar.gz" -C "$tmp" "$name"
if [ "$(uname -m)" = x86_64 ]; then
python3 - "$out/$name.tar.gz" "$out/linux-install-manifest.json" "$(cat revision)" "$version" <<'PYMANIFEST'
import hashlib, json, pathlib, sys
archive, manifest, revision, version = sys.argv[1:]
p = pathlib.Path(archive)
data = {"schema": 1, "platform": "linux-x86_64", "version": version,
        "revision": revision, "file": p.name, "size": p.stat().st_size}
with p.open("rb") as f:
    data["sha256"] = hashlib.file_digest(f, "sha256").hexdigest()
pathlib.Path(manifest).write_text(json.dumps(data, indent=2) + "\n")
PYMANIFEST
fi
