#!/usr/bin/env python3
"""Compare APKs before replacing an owner artifact. Never extract or execute an APK."""
import argparse
from pathlib import Path
import re
import subprocess

QA = "su.accordcode.agent.harnessqa"
QA_CERT = "0dbb9850face49509a17641db9c254348e364329867e9d540f70a46030e23f78"
PACKAGES = {"su.accordcode.agent", "su.accordcode.agent.qa", "su.accordcode.agent.fastqa", QA}


def inspect(tools, apk):
    def run(name, *args):
        return subprocess.check_output([tools/name, *args, apk], text=True, timeout=180)
    report = run("apksigner", "verify", "--verbose", "--print-certs")
    certs = re.findall(r"^Signer #\d+ certificate SHA-256 digest: ([0-9a-f]{64})$", report, re.M)
    if len(certs) != 1 or "Verified using v2 scheme (APK Signature Scheme v2): true" not in report:
        raise ValueError("Expected a single v2-verified signer")
    match = re.search(r"^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'",
                      run("aapt2", "dump", "badging"), re.M)
    if not match or match[1] not in PACKAGES:
        raise ValueError("Unexpected Android package")
    return match[1], int(match[2]), match[3], certs[0]


def continuity(tools, previous, apk, expected, allow_same=False):
    old = inspect(tools, previous)
    new = inspect(tools, apk)
    if old[0] != new[0] or old[3] != new[3] or (expected and expected != new[3]):
        raise ValueError("Package or signer changed")
    if new[1] < old[1] or (new[1] == old[1] and not allow_same):
        raise ValueError("Android versionCode must increase")
    if new[0] == QA and not allow_same and (new[3] != QA_CERT or new[1] <= 10020):
        raise ValueError("Unexpected QA 10020 lineage")
    return new


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--tools", type=Path, required=True)
    p.add_argument("--previous", type=Path, required=True)
    p.add_argument("--certificate-sha256", required=True)
    p.add_argument("apk", type=Path)
    a = p.parse_args()
    if not re.fullmatch("[a-f0-9]{64}", a.certificate_sha256):
        p.error("Expected an independently confirmed SHA256 certificate fingerprint")
    print("Continuity OK", *continuity(a.tools, a.previous, a.apk, a.certificate_sha256))
