#!/usr/bin/env python3
"""Fail closed if a signed Android release differs from its checked source/payload."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import urllib.parse
import zipfile
import tarfile

parser = argparse.ArgumentParser()
parser.add_argument("apk", type=Path)
parser.add_argument("--build-tools", type=Path, required=True)
parser.add_argument("--version", required=True)
parser.add_argument("--package", choices=("su.accordcode.agent", "su.accordcode.agent.qa", "su.accordcode.agent.fastqa", "su.accordcode.agent.harnessqa"), default="su.accordcode.agent")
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
require(package and package[1] == args.package, "Unexpected Android package")
require(package[3] == args.version and int(package[2]) >= args.minimum_code,
        "Unexpected version or nonmonotonic Android version code")
native = re.search(r"^native-code: (.+)$", badging, re.M)
require(native and set(re.findall(r"'([^']+)'", native[1])) == {"arm64-v8a", "x86_64"},
        "Expected exactly the two supported native ABIs")
permissions = tool("aapt2", "dump", "permissions", args.apk)
permitted = {"android.permission.INTERNET", "android.permission.ACCESS_NETWORK_STATE",
             "android.permission.FOREGROUND_SERVICE", "android.permission.FOREGROUND_SERVICE_SPECIAL_USE",
             "android.permission.POST_NOTIFICATIONS", "android.permission.WAKE_LOCK"}
requested = set(re.findall(r"uses-permission: name='([^']+)'", permissions))
required = {"android.permission.INTERNET", "android.permission.FOREGROUND_SERVICE",
            "android.permission.POST_NOTIFICATIONS", "android.permission.WAKE_LOCK"}
# Since 10029, user-initiated on-device dictation is the only new permission.
# Runtime permission checks still gate microphone access; no service records audio.
if int(package[2]) >= 10029:
    permitted.add("android.permission.RECORD_AUDIO")
    required.add("android.permission.RECORD_AUDIO")
require(requested <= permitted and required <= requested,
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
    for name in ("user-data", "provision.sh", "accordcode-embedded.service", "bootstrap.py", "network-config"):
        require(z.read(prefix + name) == (root / "android-linux/guest" / name).read_bytes(),
                f"Shipped guest {name} differs from repository")
    harness_names = ("harness.py", "harness_pty.py")
    harness_sums = z.read(prefix + "harness.sha256").decode("ascii")
    require(harness_sums == "".join(sha(prefix + n) + "  " + n + "\n" for n in harness_names),
            "Bundled harness manager manifest mismatch")
    for name in harness_names:
        require(z.read(prefix + name) == (root / "mobile-linux" / name).read_bytes(),
                f"Shipped manager {name} differs from repository")
    if args.require_offline_manifest:
        name = prefix + "runtime-manifest.json"
        require(name in fileset, "Offline Debian download manifest missing")
        manifest_bytes = z.read(name)
        manifest_path = root / "android/app/src/main/assets/embedded-guest/runtime-manifest.json"
        require(manifest_path.is_file() and manifest_bytes == manifest_path.read_bytes(),
                "Signed Debian download lock differs from repository")
        data = json.loads(manifest_bytes)
        require(data.get("version") == 1 and data.get("architecture") == "arm64",
                "Unexpected Debian offline manifest ABI")
        packages = data.get("packages", [])
        require(isinstance(packages, list) and bool(packages), "Package lock is empty")
        require(len({p["filename"] for p in packages}) == len(packages), "Duplicate package lock entry")
        def official(url, host):
            u = urllib.parse.urlsplit(url)
            require(u.scheme == "https" and u.netloc == host and not u.query and not u.fragment,
                    f"Unexpected upstream download endpoint: {url}")
            return u.path
        for p in packages:
            require(re.fullmatch(r"[A-Za-z0-9.+_:%~=-]+\.deb", p["filename"])
                    and isinstance(p["size"], int) and 0 < p["size"] < 2**31
                    and re.fullmatch(r"[0-9a-f]{64}", p["sha256"]), "Malformed Debian package lock entry")
            path = official(p["url"], "deb.debian.org")
            require(path.startswith(("/debian/pool/", "/debian-security/pool/updates/")) and
                    urllib.parse.unquote(path.rsplit("/", 1)[-1]) == p["filename"],
                    "Package lock filename does not match upstream path")
            if p.get("fallback_url"):
                require(re.fullmatch(r"/file/[a-f0-9]{40}", official(p["fallback_url"], "snapshot.debian.org")),
                        "Invalid Debian snapshot fallback")
        image = data.get("image")
        require(isinstance(image, dict), "Pinned Debian image missing")
        image_path = official(image["url"], "cloud.debian.org")
        require(re.fullmatch(r"/images/cloud/trixie/([0-9]{8}-[0-9]+)/debian-13-genericcloud-arm64-\1\.qcow2", image_path)
                and isinstance(image["size"], int) and 0 < image["size"] <= 900*1024*1024
                and re.fullmatch(r"[0-9a-f]{128}", image["sha512"]), "Malformed pinned Debian image")
        fast_meta = prefix + "fast-image.manifest"
        fast_disk = prefix + "fast-image.qcow2"
        fast_packages = prefix + "fast-packages.tar"
        require((fast_meta in fileset) == (fast_disk in fileset) == (fast_packages in fileset), "Incomplete bundled fast image")
        if fast_meta in fileset:
            fm = re.fullmatch(r"version=1\nbase=([a-f0-9]{128})\nengine=([a-f0-9]{64})\nsha512=([a-f0-9]{128})\nsize=([1-9][0-9]{0,10})\n", z.read(fast_meta).decode("ascii"))
            require(fm and fm[1] == image["sha512"] and fm[2] == m[1] and int(fm[4]) == z.getinfo(fast_disk).file_size <= 900*1024*1024, "Fast image provenance/size mismatch")
            with z.open(fast_disk) as f:
                require(hashlib.file_digest(f, "sha512").hexdigest() == fm[3], "Fast image checksum mismatch")
            package_lock = {p["filename"]: p for p in packages}
            with z.open(fast_packages) as f, tarfile.open(fileobj=f, mode="r|") as tar:
                seen = set()
                for entry in tar:
                    require(entry.isfile() and entry.name in package_lock and entry.name not in seen, "Unexpected fast package member")
                    pinned = package_lock[entry.name]
                    require(entry.size == pinned["size"], "Fast package size mismatch")
                    with tar.extractfile(entry) as item:
                        require(hashlib.file_digest(item, "sha256").hexdigest() == pinned["sha256"], "Fast package digest mismatch")
                    seen.add(entry.name)
                require(seen == set(package_lock), "Missing fast package member")
            print("Prepared Debian fast image provenance, size, SHA512, and offline packages verified.")
        print(f"Signed APK Debian lock: {len(packages)} pinned upstream artifact references.")
    print("Guest engine and source assets verified.")
print("RELEASE_APK_OK")
