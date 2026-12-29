#!/usr/bin/env python3
"""Fail closed if a signed Android release differs from its checked source/payload."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import zipfile

parser = argparse.ArgumentParser()
parser.add_argument("apk", type=Path)
parser.add_argument("--build-tools", type=Path, required=True)
parser.add_argument("--version", required=True)
parser.add_argument("--minimum-code", type=int, required=True)
parser.add_argument("--certificate-sha256", required=True)
parser.add_argument("--require-offline-manifest", action="store_true")
args = parser.parse_args()

def require(condition, message):
    if not condition:
        raise SystemExit(message)

root = Path(__file__).resolve().parents[2]
def tool(name, *values):
    result = subprocess.run([str(args.build_tools / name), *map(str, values)],
                            text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    require(result.returncode == 0, f"{name} failed: {result.stderr}")
    return result.stdout

badging = tool("aapt2", "dump", "badging", args.apk)
package = re.search(r"^package: name='([^']+)' versionCode='(\d+)' versionName='([^']+)'", badging, re.M)
require(package and package[1] == "su.accordcode.work", "Unexpected Android package")
require(package[3] == args.version and int(package[2]) >= args.minimum_code,
        "Unexpected version or nonmonotonic Android version code")
native = re.search(r"^native-code: (.+)$", badging, re.M)
require(native and set(re.findall(r"'([^']+)'", native[1])) == {"arm64-v8a", "x86_64"},
        "Expected exactly the two supported native ABIs")
permissions = tool("aapt2", "dump", "permissions", args.apk)
permitted = {"android.permission.INTERNET", "android.permission.ACCESS_NETWORK_STATE",
             "android.permission.FOREGROUND_SERVICE", "android.permission.FOREGROUND_SERVICE_SPECIAL_USE",
             "android.permission.POST_NOTIFICATIONS"}
requested = set(re.findall(r"uses-permission: name='([^']+)'", permissions))
require(requested <= permitted and {"android.permission.INTERNET",
        "android.permission.FOREGROUND_SERVICE", "android.permission.POST_NOTIFICATIONS"} <= requested,
        f"Unexpected Android permissions: {requested ^ permitted}")
signed = tool("apksigner", "verify", "--verbose", "--print-certs", args.apk)
fingerprints = re.findall(r"Signer #\d+ certificate SHA-256 digest: ([0-9a-fA-F]+)", signed)
require(fingerprints == [args.certificate_sha256.lower()], "APK signing identity changed")
require("Verified using v2 scheme (APK Signature Scheme v2): true" in signed,
        "APK Signature Scheme v2 verification missing")
tool("zipalign", "-c", "-P", "16", "4", args.apk)
print(f"Signed package {package[1]} {package[3]} (version code {package[2]}) verified.")

with zipfile.ZipFile(args.apk) as z:
    files = [f.filename for f in z.infolist() if not f.is_dir()]
    require(len(files) == len(set(files)), "Duplicate APK archive entries")
    fileset = set(files)
    forbidden = re.compile(r"(^|/)([^/]+\.(?:p12|keystore|jks)|hosts\.yml|id_rsa|id_ed25519)$", re.I)
    require(not any(forbidden.search(f) for f in files), "Unexpected signing or credential file in APK")
    def sha(name):
        with z.open(name) as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()
    manifest = "assets/third-party-licenses/manifest/"
    for abi, machine in (("arm64-v8a", 183), ("x86_64", 62)):
        data = json.loads(z.read(manifest + abi + ".json"))
        require(data["abi"] == abi and "headless_shim" in data, f"Wrong native manifest {abi}")
        entries = {entry["file"]: entry for entry in data["files"]}
        shim = entries.get("libjack.so.0.so", {})
        require(shim.get("license") == "MIT" and shim.get("needed") == [], "Unverified headless shim")
        require(not any(name.startswith("libdb-18.") for name in entries), "Unexpected Berkeley DB binary")
        prefix = f"lib/{abi}/"
        require({f[len(prefix):] for f in files if f.startswith(prefix)} == set(entries),
                f"Unexpected/missing native package files in {abi}")
        for name, entry in entries.items():
            full = prefix + name
            require(sha(full) == entry["sha256"], f"Native digest mismatch: {full}")
            with z.open(full) as f:
                elf = f.read(20)
            require(elf[:4] == b"\x7fELF" and elf[4:6] == b"\x02\x01"
                    and int.from_bytes(elf[18:20], "little") == machine, f"Wrong ELF ABI: {full}")
        assets = data["assets"]
        prefix = "assets/qemu-data/"
        require({f[len(prefix):] for f in files if f.startswith(prefix)} == set(assets),
                "Unexpected/missing QEMU firmware assets")
        for name, expected in assets.items():
            require(sha(prefix + name) == expected, f"Firmware digest mismatch: {name}")
        print(f"{abi}: {len(entries)} native files and {len(assets)} firmware files verified.")

    prefix = "assets/embedded-guest/"
    engine = "accordcode-linux-aarch64"
    expected = z.read(prefix + "engine.sha256").decode("ascii")
    m = re.fullmatch(r"([0-9a-f]{64})  accordcode-linux-aarch64\s*", expected)
    require(m and sha(prefix + engine) == m[1], "Bundled engine checksum mismatch")
    with z.open(prefix + engine) as f:
        elf = f.read(20)
    require(elf[:4] == b"\x7fELF" and elf[4:6] == b"\x02\x01"
            and int.from_bytes(elf[18:20], "little") == 183, "Wrong guest engine ABI")
    for name in ("user-data", "provision.sh", "accordcode-embedded.service", "bootstrap.py"):
        require(z.read(prefix + name) == (root / "android-linux/guest" / name).read_bytes(),
                f"Shipped guest {name} differs from repository")
    if args.require_offline_manifest:
        name = prefix + "debian-packages.json"
        require(name in fileset, "Offline Debian download manifest missing")
        data = json.loads(z.read(name))
        require(data.get("version") == 1 and data.get("architecture") == "arm64",
                "Unexpected Debian offline manifest ABI")
        packages = data.get("packages", [])
        require(isinstance(packages, list) and bool(packages), "Package lock is empty")
        require(len({p["filename"] for p in packages}) == len(packages), "Duplicate package lock entry")
        for p in packages:
            require(re.fullmatch(r"[A-Za-z0-9.+_:%~=-]+\.deb", p["filename"])
                    and isinstance(p["size"], int) and 0 < p["size"] < 2**31
                    and re.fullmatch(r"[0-9a-f]{64}", p["sha256"])
                    and str(p["url"]).startswith("https://"), "Malformed Debian package lock entry")
        require(isinstance(data.get("image"), dict), "Pinned Debian image missing")
        print(f"Signed Debian lock: {len(packages)} verified upstream artifact references.")
    print("Guest engine and source assets verified.")
print("RELEASE_APK_OK")
