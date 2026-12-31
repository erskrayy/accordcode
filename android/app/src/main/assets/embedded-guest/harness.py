#!/usr/bin/env python3
"""Explicit, rootless installation of original agent CLIs in AccordCode's Debian guest."""
from __future__ import annotations

import argparse
import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import stat
import subprocess as sp
import sys
import tarfile
import tempfile

VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+\Z")
DIGEST = re.compile(r"[0-9a-f]{64}\Z")
CLIENTS = ("codex", "claude", "opencode")
CLAUDE = "https://downloads.claude.ai/claude-code-releases"
KEY = "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE"
GPGV = "/usr/bin/gpgv"
GPG = "/usr/bin/gpg"
# Avoid unbounded downloads or tar expansion on a phone: 2 GiB installed.
LIMIT = 1024 * 1024 * 1024
EXPANDED_LIMIT = 2 * LIMIT
CLAUDE_MIN_MIB = 2048
# Account for kernel-reserved memory on a 2 GiB guest. 4 GiB remains recommended.
CLAUDE_MIN_TOTAL_MIB = 1900
INSTALL_STAGE = "preflight"
PROJECT = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")


def version(s):
    if not isinstance(s, str) or not VERSION.fullmatch(s):
        raise RuntimeError("Expected a stable numeric release (x.y.z)")
    return s


def digest(s):
    if not isinstance(s, str) or not DIGEST.fullmatch(s):
        raise RuntimeError("Missing or invalid official SHA-256")
    return s


class DownloadInterrupted(RuntimeError):
    def __init__(self, code):
        self.code = code
        super().__init__(f"Download interrupted (curl {code}). Check network and retry.")


def download_error_code(code):
    if code in (5, 6):
        return "dns"
    if code == 7:
        return "connect"
    if code == 28:
        return "timeout"
    if code in (35, 51, 58, 60, 77):
        return "tls"
    if code == 22:
        return "http"
    return "network"


def download(url, dest, maximum):
    # Fixed HTTPS official origins only. CDN redirects are HTTPS only, artifact
    # contents are checked against release metadata before any execution.
    if not url.startswith(("https://api.github.com/repos/", "https://github.com/",
                           "https://downloads.claude.ai/")):
        raise RuntimeError("Unsupported download origin")
    # Metadata/keys are small; do not make a failed metadata request wait as
    # long as a full binary. The actual binary keeps the slow-network budget.
    max_seconds = 90 if maximum <= 8 * 1024 * 1024 else 900
    command = ["curl", "--disable", "--proto", "=https", "--proto-redir", "=https",
            "--location", "--max-redirs", "5", "--fail", "--silent", "--show-error",
            "--connect-timeout", "20", "--max-time", str(max_seconds), "--max-filesize", str(maximum),
            "--user-agent", "AccordCode-Harness/1", "--output", str(dest)]
    http1 = False
    for attempt in range(2):
        try:
            sp.run(command + (["--http1.1"] if http1 else []) + [url], check=True, timeout=max_seconds+20)
            break
        except sp.CalledProcessError as error:
            # Retry a transient handshake or exhausted HTTP/2 stream once.
            # Certificate and signature errors remain fatal; TLS verification
            # and HTTPS-only redirects are unchanged on both attempts.
            if error.returncode not in (5, 6, 7, 16, 18, 28, 35, 52, 55, 56, 92):
                raise
            if attempt:
                raise DownloadInterrupted(error.returncode) from error
            http1 = error.returncode in (16, 92)
            dest.unlink(missing_ok=True)
    if dest.stat().st_size > maximum:
        raise RuntimeError("Download exceeds limit")


def fetch_json(url, dest):
    download(url, dest, 8 * 1024 * 1024)
    return json.loads(dest.read_text())


def check(path, expected):
    with path.open("rb") as f:
        actual = hashlib.file_digest(f, "sha256").hexdigest()
    if actual != expected:
        raise RuntimeError("Official release checksum mismatch")


def github(client, requested, arch, temp):
    repo = {"codex": "openai/codex", "opencode": "anomalyco/opencode"}[client]
    prefix = {"codex": "rust-v", "opencode": "v"}[client]
    endpoint = "latest" if requested == "latest" else f"tags/{prefix}{version(requested)}"
    meta = fetch_json(f"https://api.github.com/repos/{repo}/releases/{endpoint}", temp / "release.json")
    tag = meta["tag_name"]
    if meta.get("draft") or meta.get("prerelease") or not tag.startswith(prefix):
        raise RuntimeError("Refusing non-stable release")
    resolved = version(tag.removeprefix(prefix))
    if requested != "latest" and resolved != requested:
        raise RuntimeError("Release version mismatch")
    asset = (f"codex-package-{arch}-unknown-linux-musl.tar.gz" if client == "codex"
             else f"opencode-linux-{'arm64' if arch == 'aarch64' else 'x64'}.tar.gz")
    matches = [item for item in meta["assets"] if item["name"] == asset]
    if len(matches) != 1:
        raise RuntimeError(f"Official stable release lacks the {arch} package")
    item = matches[0]
    raw_digest = item.get("digest", "")
    if not isinstance(raw_digest, str) or not raw_digest.startswith("sha256:"):
        raise RuntimeError("Missing official asset SHA-256")
    expected = digest(raw_digest.removeprefix("sha256:"))
    size = item.get("size")
    if not isinstance(size, int) or not 0 < size <= LIMIT:
        raise RuntimeError("Official package exceeds download limit")
    url = f"https://github.com/{repo}/releases/download/{tag}/{asset}"
    if item["browser_download_url"] != url:
        raise RuntimeError("Unexpected official asset URL")
    return resolved, expected, url, size, "github_release_sha256"


def dearmor_public_key(armor: bytes) -> bytes:
    """Decode exactly one armored OpenPGP public-key block, checking CRC24."""
    lines = armor.decode("ascii").splitlines()
    if len(lines) < 4 or lines[0] != "-----BEGIN PGP PUBLIC KEY BLOCK-----" or lines[-1] != "-----END PGP PUBLIC KEY BLOCK-----":
        raise RuntimeError("Unexpected Anthropic public key armor")
    i = 1
    while i < len(lines) - 1 and lines[i]:
        if not re.fullmatch(r"[A-Za-z0-9-]+: [ -~]+", lines[i]):
            raise RuntimeError("Unexpected Anthropic public key armor header")
        i += 1
    if i >= len(lines) - 2 or lines[i] != "":
        raise RuntimeError("Missing public key armor separator")
    body = lines[i + 1:-1]
    crc = None
    if body and body[-1].startswith("="):
        if not re.fullmatch(r"=[A-Za-z0-9+/]{4}", body[-1]):
            raise RuntimeError("Invalid public key armor CRC")
        crc = base64.b64decode(body.pop()[1:], validate=True)
    if not body or any(not re.fullmatch(r"[A-Za-z0-9+/=]+", line) for line in body):
        raise RuntimeError("Invalid public key armor data")
    key = base64.b64decode("".join(body), validate=True)
    if not key or len(key) > 65536:
        raise RuntimeError("Invalid public key size")
    if crc is not None:
        value = 0xB704CE
        for byte in key:
            value ^= byte << 16
            for _ in range(8):
                value <<= 1
                if value & 0x1000000:
                    value ^= 0x1864CFB
        if value.to_bytes(3, "big") != crc:
            raise RuntimeError("Invalid public key armor CRC")
    return key


def claude_release(requested, arch, temp):
    gpgv = os.access(GPGV, os.X_OK)
    if not gpgv and not os.access(GPG, os.X_OK):
        raise RuntimeError("Claude Code requires gpgv or gpg to verify the signed Anthropic manifest. Ask the Debian administrator to install gpgv from Debian's signed repository.")
    if requested == "latest":
        latest = temp / "latest"
        download(CLAUDE + "/latest", latest, 1024)
        resolved = version(latest.read_text().strip())
    else:
        resolved = version(requested)
    manifest = temp / "manifest.json"
    sig = temp / "manifest.json.sig"
    public_key = temp / "claude.asc"
    download(f"{CLAUDE}/{resolved}/manifest.json", manifest, 1024 * 1024)
    download(f"{CLAUDE}/{resolved}/manifest.json.sig", sig, 65536)
    download("https://downloads.claude.ai/keys/claude-code.asc", public_key, 65536)
    home = temp / "gnupg"
    home.mkdir(mode=0o700)
    # Debian's minimal guest may only include gpgv. Decode the official
    # ASCII armor into an isolated binary public keyring; never import it into
    # the user keychain, start a key agent, or trust a key by UID alone.
    keyring = home / "trusted.gpg"
    keyring.write_bytes(dearmor_public_key(public_key.read_bytes()))
    if gpgv:
        command = [GPGV, "--homedir", str(home), "--keyring", str(keyring),
                   "--status-fd", "1", str(sig), str(manifest)]
    else:
        command = [GPG, "--no-options", "--homedir", str(home), "--batch", "--no-tty",
                   "--no-default-keyring", "--keyring", str(keyring), "--no-auto-key-retrieve",
                   "--no-auto-check-trustdb", "--trust-model", "always",
                   "--status-fd", "1", "--verify", str(sig), str(manifest)]
    result = sp.run(command, check=True, stdout=sp.PIPE, stderr=sp.DEVNULL, text=True, timeout=30)
    valid = [line.split() for line in result.stdout.splitlines() if line.startswith("[GNUPG:] VALIDSIG ")]
    invalid = {"BADSIG", "ERRSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG", "NODATA", "KEYEXPIRED", "SIGEXPIRED", "KEYREVOKED"}
    statuses = {line.split()[1] for line in result.stdout.splitlines() if line.startswith("[GNUPG:] ") and len(line.split()) >= 2}
    if statuses & invalid or len(valid) != 1 or valid[0][-1] != KEY:
        raise RuntimeError("Anthropic release signature fingerprint mismatch")
    meta = json.loads(manifest.read_text())
    if meta.get("version") != resolved:
        raise RuntimeError("Manifest version mismatch")
    target = "linux-arm64" if arch == "aarch64" else "linux-x64"
    entry = meta["platforms"][target]
    expected = digest(entry["checksum"])
    # Manifest size field varies by build; SHA-256 always required.
    size = entry.get("size", None)
    if size is not None and (not isinstance(size, int) or not 0 < size <= LIMIT):
        raise RuntimeError("Official package exceeds download limit")
    return resolved, expected, f"{CLAUDE}/{resolved}/{target}/claude", size, "anthropic_signed_manifest"


def unpack(archive, destination):
    destination.mkdir(mode=0o700)
    total = count = 0
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            count += 1
            if count > 10000:
                raise RuntimeError("Archive has too many entries")
            name = PurePosixPath(member.name)
            if name.is_absolute() or ".." in name.parts or "\\" in member.name or not name.parts:
                if member.name in (".", "./") and member.isdir():
                    continue
                raise RuntimeError("Unsafe archive path")
            out = destination.joinpath(*name.parts)
            if member.isdir():
                out.mkdir(parents=True, mode=0o700, exist_ok=True)
                continue
            if not member.isfile() or member.size < 0 or member.mode & 0o7000:
                raise RuntimeError("Unsafe archive entry (link, special file or privileged mode)")
            total += member.size
            if total > EXPANDED_LIMIT:
                raise RuntimeError("Archive exceeds expanded size limit")
            out.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as source, out.open("xb") as target:
                shutil.copyfileobj(source, target, 1024 * 1024)
            out.chmod(0o700 if member.mode & 0o111 else 0o600)


def private_dir(path):
    if path.resolve() != path or path.is_symlink() or (path.exists() and not path.is_dir()):
        raise RuntimeError(f"Unsafe harness directory: {path.name}")
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    if path.stat().st_uid != os.getuid() or path.stat().st_mode & 0o022:
        raise RuntimeError(f"Unsafe harness directory permissions: {path.name}")


def layout(client):
    return Path("bin/codex") if client == "codex" else Path(client)


def managed(root, bindir, client):
    link = bindir / client
    if not link.is_symlink():
        return None
    target = Path(os.readlink(link))
    base = root / client
    try:
        rel = target.relative_to(base)
    except ValueError:
        return None
    if len(rel.parts) < 2 or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{64}", rel.parts[0]):
        return None
    generation = base / rel.parts[0]
    if target != generation / layout(client) or target.resolve() != target or not target.is_file():
        return None
    try:
        receipt = json.loads((generation / "accordcode-receipt.json").read_text())
        if receipt["client"] != client or generation.name != version(receipt["version"]) + "-" + digest(receipt["sha256"]):
            return None
        return {k: receipt[k] for k in ("client", "version", "sha256", "provenance")} | {"state": "managed"}
    except (OSError, ValueError, KeyError, RuntimeError):
        return None


def memory_mib():
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                return int(line.split()[1]) // 1024
    except (OSError, ValueError):
        pass
    return 0


def status(root, bindir, client):
    receipt = managed(root, bindir, client)
    if not receipt:
        present = (bindir / client).exists() or (bindir / client).is_symlink() or shutil.which(client)
        receipt = {"client": client, "state": "external" if present else "not_installed"}
    # A 2 GiB assigned VM reports slightly less after kernel reservation.
    memory_ok = client != "claude" or memory_mib() >= CLAUDE_MIN_TOTAL_MIB
    return receipt | {"launch_ready": receipt["state"] == "managed" and memory_ok, "memory_ok": memory_ok,
                      "minimum_guest_mib": CLAUDE_MIN_MIB if client == "claude" else None}


def clean_env(client):
    allowed = ["HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TERM", "COLORTERM",
               "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME",
               "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
    config = {"codex": "CODEX_HOME", "claude": "CLAUDE_CONFIG_DIR", "opencode": "OPENCODE_CONFIG_DIR"}[client]
    env = {k: os.environ[k] for k in allowed + [config] if k in os.environ}
    env["PATH"] = str(Path.home() / ".local/bin") + ":/usr/local/bin:/usr/bin:/bin"
    env.setdefault("TERM", "xterm-256color")
    # Native credentials stay in the vendor CLI. Disable Claude background
    # replacement when launched by this managed entry point.
    if client == "claude":
        env["DISABLE_UPDATES"] = "1"
    if client == "opencode":
        env["OPENCODE_DISABLE_AUTOUPDATE"] = "true"
    return env


def generation_manifest(root):
    """Fingerprint a real, private tree without following links.
    Used only for a verified staged release and a same-named orphan left by
    interrupted activation. Never replace or delete an old generation.
    """
    info = root.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o022:
        raise RuntimeError("Unsafe existing generation directory")
    result = {}
    for path in root.rglob("*"):
        info = path.lstat()
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise RuntimeError("Unsafe existing generation permissions")
        rel = path.relative_to(root)
        if stat.S_ISDIR(info.st_mode):
            result[rel] = ("dir",)
        elif stat.S_ISREG(info.st_mode):
            with path.open("rb") as f:
                checksum = hashlib.file_digest(f, "sha256").hexdigest()
            result[rel] = ("file", info.st_size, stat.S_IMODE(info.st_mode)&0o111, checksum)
        else:
            raise RuntimeError("Unsafe existing generation entry")
    return result


def fsync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def sync_generation(root):
    """Persist all checked files and directories before the launch link."""
    directories = [root]
    for path in root.rglob("*"):
        if path.is_dir() and not path.is_symlink():
            directories.append(path)
        else:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
            try:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    raise RuntimeError("Unsafe generation file")
                os.fsync(fd)
            finally:
                os.close(fd)
    for path in sorted(directories,key=lambda d:len(d.parts),reverse=True):
        fsync_dir(path)


def install(root, bindir, client, requested, arch):
    global INSTALL_STAGE
    INSTALL_STAGE = "preflight"
    private_dir(root)
    private_dir(bindir)
    base = root / client
    private_dir(base)
    link = bindir / client
    if (link.exists() or link.is_symlink()) and not managed(root, bindir, client):
        raise RuntimeError("Existing external installation is not managed; refusing to overwrite")
    if not (link.exists() or link.is_symlink()) and shutil.which(client):
        raise RuntimeError("Existing external installation is on PATH; refusing to shadow")
    with tempfile.TemporaryDirectory(prefix=".install-", dir=base) as tempname:
        temp = Path(tempname)
        INSTALL_STAGE = "release"
        print(f"Resolving {client} official stable release...", file=sys.stderr, flush=True)
        release = claude_release(requested, arch, temp) if client == "claude" else github(client, requested, arch, temp)
        resolved, expected, url, size, provenance = release
        current = managed(root, bindir, client)
        if current and current["version"] == resolved and current["sha256"] == expected:
            return current
        if shutil.disk_usage(base).free < 2 * LIMIT:
            raise RuntimeError("At least 2 GiB free guest disk is required for a safe staged install")
        archive = temp / "asset"
        INSTALL_STAGE = "download"
        print(f"Downloading {client} {resolved}...", file=sys.stderr, flush=True)
        download(url, archive, size or LIMIT)
        if size is not None and archive.stat().st_size != size:
            raise RuntimeError("Official release size mismatch")
        INSTALL_STAGE = "verify"
        check(archive, expected)
        INSTALL_STAGE = "unpack"
        stage = temp / "release"
        if client == "claude":
            stage.mkdir(mode=0o700)
            shutil.move(archive, stage / "claude")
        else:
            unpack(archive, stage)
        binary = stage / layout(client)
        if client == "codex":
            # Full standalone package, not a stripped app-server-only binary.
            for name in ("bin/codex", "bin/codex-code-mode-host", "codex-path/rg", "codex-resources/bwrap"):
                entry = stage / name
                if not entry.is_file():
                    raise RuntimeError("Incomplete official Codex package")
                entry.chmod(0o700)
            for name in ("bin/codex-exec-server",):
                if (stage / name).is_file():
                    (stage / name).chmod(0o700)
        if not binary.is_file():
            raise RuntimeError("Official release is missing its CLI executable")
        binary.chmod(0o700)
        # Installation never authenticates or sends any prompt. Version check
        # executes only the checksum-verified CLI with no inherited credentials.
        probe_home = temp / "probe-home"
        probe_home.mkdir(mode=0o700)
        probe_env = {"HOME": str(probe_home), "PATH": "/usr/local/bin:/usr/bin:/bin",
                     "LANG": "C.UTF-8", "DISABLE_UPDATES": "1", "OPENCODE_DISABLE_AUTOUPDATE": "true"}
        INSTALL_STAGE = "probe"
        result = sp.run([str(binary), "--version"], cwd=temp, env=probe_env,
                        stdout=sp.PIPE, stderr=sp.PIPE, text=True, timeout=300, check=True)
        if not re.search(r"(?<![0-9.])" + re.escape(resolved) + r"(?![0-9.])", result.stdout):
            raise RuntimeError("CLI does not report expected version")
        INSTALL_STAGE = "activate"
        receipt = {"client": client, "version": resolved, "sha256": expected, "provenance": provenance}
        (stage / "accordcode-receipt.json").write_text(json.dumps(receipt) + "\n")
        generation = base / f"{resolved}-{expected}"
        if generation.exists() or generation.is_symlink():
            # If shutdown interrupted the last activation after the durable
            # rename, an identical generation may be safely reused. Compare
            # every file against the fresh checksum-verified stage, not just
            # its locally stored receipt. Never overwrite an unknown tree.
            if generation_manifest(generation) != generation_manifest(stage):
                raise RuntimeError("Existing generation differs from verified release; refusing to overwrite")
            sync_generation(generation)
        else:
            sync_generation(stage)
            stage.rename(generation)
            fsync_dir(base)
        # A previous generation stays untouched; running processes retain it.
        tmp_link = bindir / (".accord-harness-" + __import__("secrets").token_hex(16))
        tmp_link.symlink_to(generation / layout(client))
        try:
            if (link.exists() or link.is_symlink()) and not managed(root, bindir, client):
                raise RuntimeError("External installation appeared while downloading")
            os.replace(tmp_link, link)
            fsync_dir(bindir)
        finally:
            tmp_link.unlink(missing_ok=True)
        return receipt | {"state": "managed"}


def run_cli(root, bindir, client, project, login):
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise RuntimeError("Open a foreground guest terminal for the native CLI")
    if client == "claude" and memory_mib() < CLAUDE_MIN_TOTAL_MIB:
        raise RuntimeError("Claude Code needs at least 2 GiB in AccordCode experimental mode; 4 GiB is recommended")
    if not managed(root, bindir, client):
        raise RuntimeError("Install this harness first, or launch your external installation yourself")
    projects = Path.home() / "Projects"
    if projects.resolve() != projects or not projects.is_dir():
        raise RuntimeError("Missing or symlinked Projects directory")
    if not PROJECT.fullmatch(project or ""):
        raise RuntimeError("Choose a valid project")
    cwd = projects / project
    if cwd.resolve() != cwd or not cwd.is_dir():
        raise RuntimeError("Choose an existing non-symlink project directory")
    args = {"codex": ["login", "--device-auth"], "claude": ["auth", "login"], "opencode": ["auth", "login"]}[client] if login else []
    os.chdir(cwd)
    os.execve(str(bindir / client), [str(bindir / client), *args], clean_env(client))


def main():
    os.umask(0o077)
    if os.getuid() == 0:
        raise RuntimeError("Do not install or run harnesses as root")
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="action", required=True)
    s = sub.add_parser("status"); s.add_argument("client", choices=CLIENTS, nargs="?")
    for action in ("install", "update"):
        s = sub.add_parser(action); s.add_argument("client", choices=CLIENTS)
        s.add_argument("--version", default="latest"); s.add_argument("--yes", action="store_true")
        s.add_argument("--json-errors", action="store_true", help=argparse.SUPPRESS)
    for action in ("run", "login"):
        s = sub.add_parser(action); s.add_argument("client", choices=CLIENTS)
        s.add_argument("--project", required=True)
    a = p.parse_args()
    root = Path.home() / ".local/share/accordcode-harnesses"
    bindir = Path.home() / ".local/bin"
    if a.action == "status":
        print(json.dumps([status(root, bindir, c) for c in ([a.client] if a.client else CLIENTS)]))
        return
    if a.action in ("run", "login"):
        run_cli(root, bindir, a.client, a.project, a.action == "login")
        return
    if not a.yes:
        p.error("Installation is optional. Review the download and explicitly confirm with --yes")
    arch = platform.machine()
    if platform.system() != "Linux" or arch not in ("aarch64", "x86_64"):
        raise RuntimeError("Supported guest architecture: Debian Linux ARM64 or x86_64")
    if a.action == "update" and not managed(root, bindir, a.client):
        raise RuntimeError("Install a managed harness before requesting an update")
    private_dir(root)
    lock = root / ".lock"
    with os.fdopen(os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600), "w") as f:
        fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        print(json.dumps(install(root, bindir, a.client, a.version, arch)))


def failure_code(exc):
    # Report only a fixed failure category, never subprocess args or stdout.
    import errno
    if isinstance(exc, OSError) and exc.errno in (errno.ENOSPC, errno.EDQUOT):
        return "disk_space"
    if isinstance(exc, DownloadInterrupted):
        return download_error_code(exc.code)
    if isinstance(exc, sp.CalledProcessError) and INSTALL_STAGE in ("release", "download"):
        # A non-curl signature or metadata subprocess error remains release verification.
        cmd=exc.cmd
        if isinstance(cmd,(list,tuple)) and cmd and Path(str(cmd[0])).name=="curl":
            return download_error_code(exc.returncode)
    if isinstance(exc, RuntimeError):
        msg = str(exc)
        if msg.startswith("At least 2 GiB free"):
            return "disk_space"
        if msg.startswith("Download interrupted"):
            return "network"
    if isinstance(exc, sp.TimeoutExpired):
        return "probe_timeout" if INSTALL_STAGE == "probe" else "network"
    return {"preflight":"preflight", "release":"release", "download":"download",
            "verify":"checksum", "unpack":"archive", "probe":"probe",
            "activate":"activate"}.get(INSTALL_STAGE, "preflight")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, KeyError, TypeError, ValueError, tarfile.TarError, sp.SubprocessError) as exc:
        # Avoid printing raw subprocess command arguments or response bodies.
        print("Harness operation failed: " + (str(exc) if isinstance(exc, RuntimeError) else type(exc).__name__), file=sys.stderr)
        if len(sys.argv) > 1 and sys.argv[1] in ("install", "update") and "--json-errors" in sys.argv:
            print(json.dumps({"failure": failure_code(exc)}))
            sys.exit(0)  # typed operation failure, not a verified receipt
        sys.exit(1)
