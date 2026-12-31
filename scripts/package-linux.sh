#!/usr/bin/env bash
# Produce a matched CLI/Desktop bundle from the exact committed tree, not
# stray working-directory files. No downloads or publishing are performed.
set -euo pipefail
out="$(realpath -m "${1:-dist}")"
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Linux ] || { echo "Linux packaging requires Linux" >&2; exit 1; }
git diff --quiet HEAD -- && git diff --cached --quiet -- || {
  echo "Commit changes before packaging" >&2; exit 1;
}
revision="$(git rev-parse --verify HEAD)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/source" "$out"
# Compile only files in this revision. An untracked override cannot end up
# in a release labeled with a different committed revision.
git archive "$revision" | tar -xf - -C "$tmp/source"
version="$(python3 - "$tmp/source/Cargo.toml" <<'PYVERSION'
import pathlib, re, sys, tomllib
value = tomllib.loads(pathlib.Path(sys.argv[1]).read_text())["workspace"]["package"]["version"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
    raise SystemExit("Invalid release version")
print(value)
PYVERSION
)"
name="AccordCode-$version-linux-$(uname -m)"
mkdir -p "$tmp/$name"
(cd "$tmp/source" && cargo build --release --locked --bin accordcode --target-dir "$tmp/build")
git archive "$revision" Cargo.toml desktop/{desktop,native_clients,native_rpc,update_check}.py \
    assets/accordcode-logo.{png,svg} scripts/install.sh LICENSE | tar -xf - -C "$tmp/$name"
printf '%s\n' "$revision" > "$tmp/$name/revision"
install -m755 "$tmp/build/release/accordcode" "$tmp/$name/"
reported="$("$tmp/$name/accordcode" --version)"
[[ "$reported" == "accordcode $version" || "$reported" == "accordcode $version ("*")" || "$reported" == "AccordCode $version" ]] || {
  echo "Engine version does not match package version" >&2; exit 1;
}
cd "$tmp/$name"
sha256sum accordcode revision Cargo.toml desktop/*.py assets/* scripts/install.sh >SHA256SUMS
cat > install.sh <<'INSTALL'
#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
exec bash scripts/install.sh --bundle "$PWD" "$@"
INSTALL
chmod +x install.sh
# Write outputs via temporary files beside them to avoid partial artifacts
# if the build or packaging process is interrupted.
archive_stage="$(mktemp "$out/.$name.XXXXXX")"
manifest_stage=""
cleanup_outputs() {
  rm -f -- "$archive_stage" "${manifest_stage:-}"
  rm -rf "$tmp"
}
trap cleanup_outputs EXIT
tar -czf "$archive_stage" -C "$tmp" "$name"
if [ "$(uname -m)" = x86_64 ]; then
manifest_stage="$(mktemp "$out/.linux-install-manifest.XXXXXX")"
python3 - "$archive_stage" "$manifest_stage" "$revision" "$version" "$name.tar.gz" <<'PYMANIFEST'
import hashlib, json, pathlib, sys
archive, manifest, revision, version, name = sys.argv[1:]
p = pathlib.Path(archive)
size = p.stat().st_size
if not 0 < size <= 134217728:
    raise SystemExit("Linux bundle exceeds download limit")
data = {"schema": 1, "release_epoch": 1, "platform": "linux-x86_64", "version": version,
        "revision": revision, "file": name, "size": size}
with p.open("rb") as f:
    data["sha256"] = hashlib.file_digest(f, "sha256").hexdigest()
pathlib.Path(manifest).write_text(json.dumps(data, indent=2) + "\n")
PYMANIFEST
fi
chmod 644 "$archive_stage"
mv -f -- "$archive_stage" "$out/$name.tar.gz"
if [ -n "$manifest_stage" ]; then
    chmod 644 "$manifest_stage"
    mv -f -- "$manifest_stage" "$out/linux-install-manifest.json"
fi
