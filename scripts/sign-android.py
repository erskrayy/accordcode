#!/usr/bin/env python3
"""Bind a verified production APK to its existing signing lineage and stable release."""
import argparse
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release
sys.path.insert(0, str(release.ROOT / "android"))
from continuity import continuity

client = release.client
ANDROID_RELEASES_PAUSED = True


def statement(tag, apk, cert, code, meta, issued):
    client.require(tag in {meta["version"], "v"+meta["version"], "android-v"+meta["version"]},
                   "Tag does not match the Android release")
    fields = ["AccordCode-Android-v1", "su.accordcode.agent", cert, tag, apk.name, str(code),
              str(apk.stat().st_size), client.digest(apk), meta["revision"], str(meta["build"]),
              str(issued), str(issued + 14 * 86400)]
    return ("\n".join(fields)+"\n").encode("ascii")


def main():
    # Android is temporarily outside the supported release channel.
    # Keep the signer implementation for a future, explicitly reviewed re-enable.
    if ANDROID_RELEASES_PAUSED:
        raise SystemExit("Android releases are paused. No APK update statement will be signed.")
    parser = argparse.ArgumentParser()
    for flag in ("apk", "previous", "tools", "key"):
        parser.add_argument("--"+flag, required=True, type=Path)
    parser.add_argument("--certificate-sha256", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--approve", required=True, help="Reviewed APK SHA256")
    a = parser.parse_args()
    meta, _ = release.tree()
    v = meta["version"]
    client.require(a.apk.name == f"AccordCode-Android-{v}.apk" and re.fullmatch("0[.]0[.][0-9]+", v)
                   and client.regular(a.apk) and 0 < a.apk.stat().st_size <= 1073741824
                   and client.digest(a.apk) == a.approve, "Unexpected APK")
    client.require(re.fullmatch("[0-9a-f]{64}", a.certificate_sha256), "Specify the owner's APK certificate")
    pkg, code, version, cert = continuity(a.tools, a.previous, a.apk, a.certificate_sha256)
    client.require(pkg == "su.accordcode.agent" and version == v, "Wrong Android channel or version")
    subprocess.run([sys.executable, "-IB", release.ROOT/"android/tests/verify_release_apk.py", a.apk,
                    "--build-tools", a.tools, "--version", v, "--package", pkg, "--minimum-code", str(code),
                    "--certificate-sha256", cert, "--require-offline-manifest"], check=True)
    payload = statement(a.tag, a.apk, cert, code, meta, int(time.time()))
    client.require(a.approve.encode() in payload.splitlines() and a.key.resolve().parent != a.apk.resolve().parent,
                   "APK changed or signing key in output directory")
    signature = release.sign_bytes(payload, a.key)
    client.atomic(Path(str(a.apk)+".manifest.sig"), signature, mode=0o644)
    client.atomic(Path(str(a.apk)+".manifest"), payload, mode=0o644)
    print("Signed Android update statement", pkg, version, code)


if __name__ == "__main__":
    main()
