#!/usr/bin/env python3
"""Rootless Android host launcher for a real Debian ARM64 virtual machine."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
from urllib.parse import urlparse
from urllib.request import Request, HTTPRedirectHandler, build_opener

BASE = "https://cloud.debian.org/images/cloud/trixie/latest/"
IMAGE = "debian-13-genericcloud-arm64.qcow2"
HERE = Path(__file__).resolve().parent
DEFAULT_STATE = Path.home() / ".local/share/accordcode-vm"
PROJECT = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
SSH_PORT, API_PORT = 2222, 8787
GUEST_PACKAGES = ("bubblewrap", "gnome-keyring", "libsecret-tools", "dbus-x11", "curl", "git", "ca-certificates", "openssh-server")


def require(*commands: str):
    for cmd in commands:
        if not shutil.which(cmd):
            raise RuntimeError(f"Missing command: {cmd}. See mobile-linux/README.md.")


class HTTPSOnlyRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        parsed = urlparse(newurl)
        if parsed.scheme != "https" or parsed.username or parsed.password:
            raise RuntimeError("Insecure Debian redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url: str, destination: Path, maximum: int, *, allow_mirror=False):
    # TLS + official origin. The separately obtained digest guards corruption;
    # this does not assert a detached signature verification.
    with build_opener(HTTPSOnlyRedirect()).open(Request(url, headers={"User-Agent": "AccordCode-VM/1"}), timeout=60) as response:
        parsed = urlparse(response.geturl())
        if parsed.scheme != "https" or (not allow_mirror and parsed.hostname != "cloud.debian.org"):
            raise RuntimeError("Unexpected Debian download origin")
        size = 0
        with destination.open("xb") as out:
            while chunk := response.read(1024 * 1024):
                size += len(chunk)
                if size > maximum:
                    raise RuntimeError("Download exceeds maximum size")
                out.write(chunk)


def expected_digest(sums: str) -> str:
    matches = []
    for line in sums.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[1].lstrip("*") == IMAGE:
            if re.fullmatch(r"[a-fA-F0-9]{128}", parts[0]):
                matches.append(parts[0].lower())
    if len(matches) != 1:
        raise RuntimeError("Missing/ambiguous Debian image digest")
    return matches[0]


def verify_image(path: Path, digest: str):
    with path.open("rb") as f:
        actual = hashlib.file_digest(f, "sha512").hexdigest()
    if actual != digest:
        raise RuntimeError("Debian disk checksum mismatch")


def cloud_config(user_key: str, host_private: str, host_public: str) -> dict:
    return {
        "hostname": "accordcode-vm",
        "disable_root": True,
        "ssh_pwauth": False,
        "users": [{
            "name": "accord", "shell": "/bin/bash", "lock_passwd": True,
            "groups": ["sudo"], "sudo": ["ALL=(ALL) NOPASSWD:ALL"],
            "ssh_authorized_keys": [user_key.strip()],
        }],
        "ssh_deletekeys": True,
        "ssh_genkeytypes": [],
        "ssh_keys": {"ed25519_private": host_private, "ed25519_public": host_public.strip()},
        "package_update": True,
        "packages": list(GUEST_PACKAGES),
        "write_files": [
            {"path": f"/usr/local/bin/accordcode-vm-{name}", "owner": "root:root",
             "permissions": "0755", "content": (HERE / f"guest-{name}.sh").read_text()}
            for name in ("serve", "build", "import")
        ],
    }


def keygen(path: Path):
    sp.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(path)], check=True)


def initialize(state: Path):
    require("qemu-img", "ssh-keygen", "xorriso")
    if state.exists():
        raise RuntimeError("VM directory already exists. Refusing to overwrite it.")
    state.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".accordcode-vm-", dir=state.parent) as temp:
        stage = Path(temp)
        sums, disk = stage / "SHA512SUMS", stage / "disk.qcow2"
        print("Downloading official Debian 13 ARM64 cloud image (several hundred MiB).", flush=True)
        download(BASE + "SHA512SUMS", sums, 1024 * 1024)
        download(BASE + IMAGE, disk, 2 * 1024**3, allow_mirror=True)
        verify_image(disk, expected_digest(sums.read_text()))
        sp.run(["qemu-img", "resize", "-f", "qcow2", str(disk), "12G"], check=True)
        keygen(stage / "client")
        keygen(stage / "host")
        host_key = (stage / "host.pub").read_text().split()
        (stage / "known_hosts").write_text(f"[127.0.0.1]:{SSH_PORT} {host_key[0]} {host_key[1]}\n")
        seed = stage / "seed"
        seed.mkdir()
        config = cloud_config((stage / "client.pub").read_text(), (stage / "host").read_text(),
                              (stage / "host.pub").read_text())
        (seed / "user-data").write_text("#cloud-config\n" + json.dumps(config, indent=2) + "\n")
        (seed / "meta-data").write_text("instance-id: accordcode-vm-1\nlocal-hostname: accordcode-vm\n")
        sp.run(["xorriso", "-as", "mkisofs", "-quiet", "-V", "cidata", "-J", "-R", "-o",
                str(stage / "seed.iso"), str(seed)], check=True)
        shutil.rmtree(seed)
        (stage / "host").unlink()
        (stage / "host.pub").unlink()
        (stage / "client.pub").unlink()
        sums.unlink()
        os.chmod(stage, 0o700)
        # Refuse unrelated existing directory even in concurrent init.
        state.mkdir(mode=0o700)
        for p in stage.iterdir():
            p.rename(state / p.name)
    print("VM initialized. Run vm.py start.")


def firmware(explicit: str | None = None) -> Path:
    candidates = [Path(explicit)] if explicit else [
        Path(os.environ.get("PREFIX", "/usr")) / "share/qemu/edk2-aarch64-code.fd",
        Path("/usr/share/AAVMF/AAVMF_CODE.fd"), Path("/usr/share/qemu-efi-aarch64/QEMU_EFI.fd"),
    ]
    for path in candidates:
        if path.is_file():
            return path.resolve()
    raise RuntimeError("ARM64 UEFI firmware not found. Supply --firmware or install the QEMU firmware package.")


def safe_qemu_path(path: Path) -> str:
    value = str(path)
    if "," in value or any(ord(c) < 32 for c in value):
        raise RuntimeError("Unsupported VM path")
    return value


def qemu_command(state: Path, memory: int, fw: Path) -> list[str]:
    if not 1024 <= memory <= 4096:
        raise RuntimeError("Memory must be 1024–4096 MiB")
    # Only disk + fixed NoCloud seed, no virtfs, 9p, host filesystem, or forwarded external port.
    disk, seed = [safe_qemu_path(state / name) for name in ("disk.qcow2", "seed.iso")]
    return [
        "qemu-system-aarch64", "-machine", "virt", "-accel", "tcg,thread=multi",
        "-cpu", "max", "-smp", "2", "-m", str(memory), "-bios", str(fw),
        "-drive", f"if=none,id=osdisk,format=qcow2,file={disk}",
        "-device", "virtio-blk-device,drive=osdisk",
        "-drive", f"if=none,id=seed,format=raw,readonly=on,file={seed}",
        "-device", "virtio-blk-device,drive=seed",
        "-netdev", f"user,id=net0,hostfwd=tcp:127.0.0.1:{SSH_PORT}-:22",
        "-device", "virtio-net-device,netdev=net0", "-display", "none", "-monitor", "none",
        "-serial", f"file:{safe_qemu_path(state / 'console.log')}",
        "-pidfile", str(state / "qemu.pid"), "-daemonize", "-no-reboot",
    ]


def ssh_options(state: Path) -> list[str]:
    return ["-F", "/dev/null", "-o", "StrictHostKeyChecking=yes", "-o", f"UserKnownHostsFile={state / 'known_hosts'}",
            "-o", "GlobalKnownHostsFile=/dev/null", "-o", "IdentitiesOnly=yes",
            "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "ForwardAgent=no",
            "-o", "ClearAllForwardings=no", "-i", str(state / "client")]


def ssh(state: Path, *args: str, tty=False, forward=False, check=True):
    cmd = ["ssh", *ssh_options(state), "-p", str(SSH_PORT)]
    if tty:
        cmd.append("-t")
    if forward:
        cmd += ["-o", "ExitOnForwardFailure=yes", "-L", f"127.0.0.1:{API_PORT}:127.0.0.1:{API_PORT}"]
    return sp.run([*cmd, "accord@127.0.0.1", *args], check=check)


def project(value: str) -> str:
    if not PROJECT.fullmatch(value) or value in (".", ".."):
        raise argparse.ArgumentTypeError("Project must be 1–64 letters/digits/dots/hyphens/underscores")
    return value


def upload(state: Path, source: Path, target: str):
    if not source.is_file() or source.is_symlink():
        raise RuntimeError("Choose an existing regular file (not a symlink)")
    sp.run(["scp", *ssh_options(state), "-P", str(SSH_PORT), str(source.resolve()),
            f"accord@127.0.0.1:{target}"], check=True)


def guest_ready(state: Path):
    # A failed first-boot package download can be retried without wiping data.
    ssh(state, "cloud-init status --wait; test -x /usr/bin/bwrap && test -x /usr/bin/secret-tool && test -x /usr/bin/gnome-keyring-daemon && test -x /usr/bin/dbus-run-session")


def install_engine(state: Path, source: Path):
    import secrets
    name = f".accordcode-new-{secrets.token_hex(8)}"
    remote = f"/home/accord/.local/bin/{name}"
    ssh(state, "mkdir -p /home/accord/.local/bin")
    upload(state, source, remote)
    # Only promote a runnable, project-owned executable after version check.
    ssh(state, f"chmod 700 {remote} && {remote} --version | grep -Ei '^accordcode [0-9]+\\.[0-9]+\\.[0-9]+' && mv -f {remote} /home/accord/.local/bin/accordcode")


def main():
    os.umask(0o077)
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--state", type=Path, default=DEFAULT_STATE)
    sub = p.add_subparsers(dest="action", required=True)
    sub.add_parser("init")
    s = sub.add_parser("start"); s.add_argument("--memory", type=int, default=1536); s.add_argument("--firmware")
    for cmd in ("status", "ssh", "stop", "provision"):
        sub.add_parser(cmd)
    i = sub.add_parser("install-engine"); i.add_argument("source", type=Path)
    b = sub.add_parser("build-engine"); b.add_argument("--ref", default="main")
    w = sub.add_parser("serve"); w.add_argument("--project", type=project, default="default"); w.add_argument("--network", action="store_true")
    i = sub.add_parser("import-file"); i.add_argument("source", type=Path); i.add_argument("--project", type=project, required=True)
    a = p.parse_args()
    state = a.state.expanduser().absolute()
    if a.action == "init":
        initialize(state); return
    if not state.is_dir() or state.is_symlink() or (state.stat().st_mode & 0o077):
        raise RuntimeError("Missing or non-private VM state. Run init first.")
    if a.action == "start":
        require("qemu-system-aarch64")
        if (state / "qemu.pid").exists():
            raise RuntimeError("VM already running or stale PID file; inspect console before removing stale file.")
        sp.run(qemu_command(state, a.memory, firmware(a.firmware)), check=True)
        print("VM started. First boot may take several minutes. Run vm.py status.")
    elif a.action == "status":
        ssh(state, "cloud-init status", check=False)
    elif a.action == "ssh":
        ssh(state, tty=True)
    elif a.action == "stop":
        ssh(state, "sudo systemctl poweroff", check=False)
    elif a.action == "provision":
        ssh(state, "cloud-init status --wait || true; sudo apt-get update && sudo apt-get install -y --no-install-recommends " + " ".join(GUEST_PACKAGES), tty=True)
        guest_ready(state)
    elif a.action == "install-engine":
        guest_ready(state)
        install_engine(state, a.source)
    elif a.action == "build-engine":
        if a.ref != "main" and not re.fullmatch(r"[0-9a-f]{40}", a.ref):
            raise RuntimeError("Use main or an exact commit hash")
        guest_ready(state)
        ssh(state, f"/usr/local/bin/accordcode-vm-build {a.ref}", tty=True)
    elif a.action == "serve":
        guest_ready(state)
        ssh(state, f"/usr/local/bin/accordcode-vm-serve {a.project} {'yes' if a.network else 'no'}", tty=True, forward=True)
    elif a.action == "import-file":
        name = a.source.name
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name):
            raise RuntimeError("Choose a safe filename (letters, digits, dots, underscores, hyphens)")
        folder = f"/home/accord/Projects/{a.project}"
        # No symlinks or overwrite: stage the transfer then use a hard link with no replacement.
        import secrets
        stage = f"/home/accord/.accord-import-{secrets.token_hex(8)}"
        ssh(state, f"mkdir -p {folder} && test \"$(realpath {folder})\" = {folder}")
        upload(state, a.source, stage)
        ssh(state, f"/usr/local/bin/accordcode-vm-import {a.project} {name} {Path(stage).name}")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, sp.CalledProcessError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        sys.exit(1)
