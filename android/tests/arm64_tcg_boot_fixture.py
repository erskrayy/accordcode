#!/usr/bin/env python3
"""Real ARM64 no-KVM boot of the pinned Debian cloud image.

Uses the project's Cidata writer, exact VmBootConfig argument builder and
cloud-init user-data. Replaces the production provisioning workload with a
synthetic marker/echo (no passwords, keys, engine or external network).
QEMU file/pipe backends intentionally replace the Android AF_UNIX transport.
This is a host-side boot/guest-channel integration test, not Android device QA.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import time


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--image", type=Path, required=True, help="Exact pinned qcow2 from runtime-manifest.json")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument("--qemu-img", default="qemu-img")
    parser.add_argument("--firmware", type=Path, required=True, help="Host AArch64 UEFI firmware, e.g. AAVMF_CODE.fd")
    parser.add_argument("--qemu-data", type=Path, required=True)
    parser.add_argument("--memory", type=int, default=2048)
    parser.add_argument("--output-dir", type=Path, required=True, help="Evidence parent directory (new work directory is created)")
    parser.add_argument("--timeout", type=int, default=420)
    parser.add_argument("--no-nic", action="store_true", help="Check guest boot despite missing network (cloud-init may wait 120s)")
    parser.add_argument("--backend", choices=["pipe", "file"], default="pipe")
    args = parser.parse_args()
    repo = args.repo.resolve()
    image = args.image.resolve(strict=True)
    firmware = args.firmware.resolve(strict=True)
    data = args.qemu_data.resolve(strict=True)
    manifest = json.loads((repo / "android-linux/guest/runtime-manifest.json").read_text())["image"]
    with image.open("rb") as f:
        digest = hashlib.file_digest(f, "sha512").hexdigest()
    if image.stat().st_size != manifest["size"] or digest != manifest["sha512"]:
        raise SystemExit("Pinned Debian image size or SHA-512 mismatch; refusing to boot")
    args.output_dir.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="accord-tcg-", dir=args.output_dir.resolve()))
    os.chmod(work, 0o700)
    print(f"WORK={work}\nIMAGE_SHA512={digest}", flush=True)
    (work / "meta-data").write_text("instance-id: accordcode-tcg-fixture\nlocal-hostname: accordcode\n")
    shutil.copy(repo / "android-linux/guest/user-data", work / "user-data")
    fixture = """#!/bin/bash
set -euo pipefail
port=/dev/virtio-ports/accordcode.bootstrap
test -c "$port"
test "$(uname -m)" = aarch64
test -r /run/accord-seed/user-data
"""
    if args.backend == "pipe":
        fixture += """exec 5<>"$port"
printf '%s\\n' '{"version":1,"status":"progress","phase":"fixture-await-echo"}' >&5
IFS= read -r -t 20 reply <&5
[[ "$reply" == ACCORD_TCG_HOST_ECHO ]]
printf '%s\\n' '{"version":1,"status":"progress","phase":"fixture-ok"}' >&5
"""
    else:
        fixture += """timeout 5 sh -c 'printf "%s\\n" "$1" > "$2"' _ '{"version":1,"status":"progress","phase":"fixture-ok"}' "$port"
"""
    (work / "provision.sh").write_text(fixture)
    java_source = repo / "android/app/src/main/java/su/accordcode/work"
    (work / "ArgDump.java").write_text("""package su.accordcode.work;
import java.io.File;
public final class ArgDump {
    public static void main(String[] a) {
        String[] argv=VmBootConfig.args(new File(a[0]),new File(a[1]),new File(a[2]),
            new File(a[3]),new File(a[4]),Integer.parseInt(a[5]),false);
        for(String s:argv){System.out.print(s);System.out.print((char)0);}
    }
}
""")
    classes = work / "classes"
    classes.mkdir()
    subprocess.run(["javac", "-d", str(classes), *map(str, [java_source / "RuntimeFiles.java",
                    java_source / "Cidata.java", java_source / "VmBootConfig.java",
                    repo / "android/tests/RuntimeTest.java", work / "ArgDump.java"])], check=True)
    seed, disk = work / "seed.img", work / "disk.qcow2"
    subprocess.run(["java", "-cp", str(classes), "su.accordcode.work.RuntimeTest", "seed",
                    str(seed), *(str(work / f) for f in ("user-data", "meta-data", "provision.sh"))], check=True)
    subprocess.run([args.qemu_img, "create", "-f", "qcow2", "-F", "qcow2", "-b", str(image), str(disk)], check=True)
    subprocess.run([args.qemu_img, "resize", str(disk), "8G"], check=True)
    raw = subprocess.check_output(["java", "-cp", str(classes), "su.accordcode.work.ArgDump",
        str(data), str(disk), str(seed), str(work / "unused.sock"), str(work / "unused-qmp.sock"), str(args.memory)])
    vm_args = raw.rstrip(b"\0").decode().split("\0")
    def option(flag, value=None):
        i = vm_args.index(flag)
        if value is None:
            del vm_args[i:i+2]
        else:
            vm_args[i+1] = value
    option("-bios", str(firmware))
    option("-qmp")
    if args.no_nic:
        option("-netdev")
        i = vm_args.index("virtio-net-device,netdev=n0")
        del vm_args[i-1:i+1]
    else:
        option("-netdev", "user,id=n0,restrict=on")
    rx = tx = None
    status = work / "guest-status.log"
    # Fixture never has network forwarding or real credentials. Host FIFO
    # exercises both directions without a real SSH or Android socket.
    if args.backend == "pipe":
        fifo = work / "bootstrap"
        for suffix in (".in", ".out"):
            os.mkfifo(str(fifo) + suffix, 0o600)
        rx = os.open(str(fifo) + ".out", os.O_RDWR | os.O_NONBLOCK)
        tx = os.open(str(fifo) + ".in", os.O_RDWR | os.O_NONBLOCK)
        option("-chardev", f"pipe,id=bootstrap,path={str(fifo).replace(',', ',,')}")
    else:
        option("-chardev", f"file,id=bootstrap,path={str(status).replace(',', ',,')}")
    (work / "qemu-args.json").write_text(json.dumps(vm_args, indent=2))
    started = time.monotonic()
    output, offset, echoed, passed = b"", 0, False, False
    with (work / "console.log").open("wb") as console:
        vm = subprocess.Popen([args.qemu, *vm_args], stdin=subprocess.DEVNULL,
                               stdout=console, stderr=subprocess.STDOUT)
        try:
            while time.monotonic() - started < args.timeout:
                if vm.poll() is not None:
                    raise RuntimeError(f"QEMU exited with {vm.returncode}; inspect console.log")
                if rx is not None and select.select([rx], [], [], 1)[0]:
                    part = os.read(rx, 65536)
                    with status.open("ab") as f:
                        f.write(part)
                    output += part
                elif rx is None and status.exists():
                    with status.open("rb") as f:
                        f.seek(offset)
                        part = f.read()
                        offset += len(part)
                    output += part
                while b"\n" in output:
                    line, output = output.split(b"\n", 1)
                    print(f"{time.monotonic()-started:.1f}s {line.decode(errors='replace')}", flush=True)
                    try:
                        phase = json.loads(line).get("phase")
                    except ValueError:
                        continue
                    if phase == "fixture-await-echo" and tx is not None and not echoed:
                        os.write(tx, b"ACCORD_TCG_HOST_ECHO\n")
                        echoed = True
                    if phase == "fixture-ok" and (args.backend == "file" or echoed):
                        passed = True
                if passed:
                    break
                time.sleep(0.2 if rx is not None else 1)
        finally:
            vm.terminate()
            try:
                vm.wait(timeout=8)
            except subprocess.TimeoutExpired:
                vm.kill()
                vm.wait()
            if rx is not None:
                os.close(rx)
            if tx is not None:
                os.close(tx)
    print("PASS: ARM64 kernel, real NoCloud seed, fixture worker and virtio port" if passed else "FAIL: no fixture marker", flush=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(run())
