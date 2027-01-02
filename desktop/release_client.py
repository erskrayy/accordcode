"""AccordCode stable updater. Also embedded verbatim in the standalone CLI."""
import argparse
import base64
import contextlib
import fcntl
import gzip
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.parse
import urllib.request
import uuid

# Base64 DER SubjectPublicKeyInfo. Only the owner changes these at build time.
PINS = ('MIIBojANBgkqhkiG9w0BAQEFAAOCAY8AMIIBigKCAYEAjSmzGIQE0cdI8GIi2M/7wBj4+QiGrAw00988AmsO3r9iN+N8qju503nt8B1QUZ6l8EPHW5b+TpGNcgLlBMRzxCOi4WUi4aUHtlB9wL3lu4XPf2mwtDYJPVMZJ+bNhe1H7g4AqvQmHj/+rTVE0Ddo8RIgwlhwdvVAmvGByIf+8n6kXOT/W89Vhvrh2EVzYzYqZO+xGWE2p0ibbWNAaV0PYRNyfhB+cxGi8Fstu1r1EO6GqcsiwbXvl+MFxbT8mnNRszFCATPjeyn9NrrjIvy62kO+sfZYFZzXDvfvS3zI9nlVx0ILTWvtjKm0mIaOsTgSP3xiWUkADX+kCD1URZm+17j7HY7Zh+P2zHtJMhLfNcYDbhqavOKjtinfTL5LrdrWlGz8WUKWhopwb0RLIG9LJfHsVkSxQlx9AMy/ahCYvDrtrBeXi8cUGQg+JNdH4B4tJ27qk8mib/HLlgC5Z1UMh/0GXSpyw0KWpfshu/DB5dhPkW7uCUnJcbs1/B3Pqo5xAgMBAAE=',)
MIN_BUILD = 10021
MIN_VERSION = "0.0.1"
BASE = "https://github.com/erskrayy/accordcode/releases/latest/download"
LINUX = "linux-install-manifest-v2.json"
CLI_MANIFEST = "manifest-v2.json"
RELEASE_SUMS = "SHA256SUMS-v2"
MAX_SIZE = 128 << 20
LEGACY_FIXED = {"accordcode", "revision", "Cargo.toml", "desktop/desktop.py",
         "desktop/native_clients.py", "desktop/native_rpc.py", "desktop/update_check.py",
         "desktop/release_client.py", "assets/accordcode-logo.png", "assets/accordcode-logo.svg",
         "scripts/install.sh", "LICENSE"}
BROWSER_FILES = {"desktop/browser_panel.py", "desktop/browser_support.py"}
FIXED = LEGACY_FIXED | BROWSER_FILES
BROWSER_MIN_BUILD = 10032
EXTRAS = {"release_client.py", "release.cdx.json", "provenance.json", RELEASE_SUMS}
REPO = "https://github.com/erskrayy/accordcode.git"
BUNDLE_SHIM = (b'#!/usr/bin/env bash\nset -euo pipefail\ncd "$(dirname -- "$0")"\n'
               b'exec bash scripts/install.sh --bundle "$PWD" "$@"\n')


class TrustNotProvisioned(ValueError):
    """Distribution trust has not been configured by the owner."""


def require_pins():
    if not PINS:
        raise TrustNotProvisioned("Release signing keys not provisioned. Obtain an owner-pinned client.")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def version(value):
    require(isinstance(value, str) and re.fullmatch(r"(?:0|[1-9][0-9]{0,5})(?:\.(?:0|[1-9][0-9]{0,5})){2}", value),
            "Invalid stable version")
    return tuple(map(int, value.split(".")))


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def regular(path):
    return stat.S_ISREG(path.lstat().st_mode)


def read(path, limit):
    require(regular(path) and 0 < path.stat().st_size <= limit, "Invalid release file or size")
    with path.open("rb") as f:
        data = f.read(limit + 1)
    require(0 < len(data) <= limit, "File size limit")
    return data


def decode(raw):
    def unique(entries):
        result = dict(entries)
        require(len(result) == len(entries), "Duplicate JSON field")
        return result
    return json.loads(raw.decode("utf8"), object_pairs_hook=unique)


def verify(raw, signature):
    require_pins()
    require(0 < len(raw) <= 65536 and len(signature) == 384, "Invalid signed metadata size")
    with tempfile.TemporaryDirectory() as work:
        key, sig = Path(work) / "key", Path(work) / "signature"
        sig.write_bytes(signature)
        for pin in PINS:
            key.write_bytes(base64.b64decode(pin, validate=True))
            result = subprocess.run(["openssl", "dgst", "-sha256", "-keyform", "DER",
                                     "-verify", str(key), "-signature", str(sig)],
                                    input=raw, capture_output=True, timeout=10)
            if result.returncode == 0:
                return
    raise ValueError("Invalid release signature")


def validate(m, now=None):
    fields = {"schema", "product", "release_epoch", "version", "build", "revision",
              "issued", "expires", "artifacts"}
    require(type(m) is dict and set(m) == fields and m["product"] == "AccordCode/stable"
            and all(type(m[k]) is int for k in ("schema", "release_epoch", "build", "issued", "expires"))
            and m["schema"] == 2 and m["release_epoch"] == 1, "Invalid release schema or epoch")
    v = m["version"]
    require(version(v) >= version(MIN_VERSION) and MIN_BUILD <= m["build"] <= 2147483647
            and re.fullmatch("[0-9a-f]{40}", m["revision"]), "Unsupported release identity")
    now = int(time.time()) if now is None else now
    require(0 < m["expires"] - m["issued"] <= 31 * 86400
            and m["issued"] <= now + 300 and now < m["expires"], "Stale or future release")
    files = m["artifacts"]
    require(type(files) is dict and EXTRAS < set(files) and len(files) <= 24, "Missing release artifacts")
    for name, info in files.items():
        require(name in EXTRAS or re.fullmatch(
            rf"AccordCode-{re.escape(v)}-linux-(x86_64|aarch64)-signed\.tar\.gz|accordcode-{re.escape(v)}-[a-zA-Z0-9_]+(?:-[a-zA-Z0-9_]+){{2,4}}", name),
            "Invalid release artifact name")
        require(type(info) is dict and set(info) == {"sha256", "size"}
                and type(info["size"]) is int and 0 < info["size"] <= MAX_SIZE
                and re.fullmatch("[0-9a-f]{64}", info["sha256"]), "Invalid release digest or size")
    return m


def safe_url(raw):
    require(not re.search(r"[\x00-\x20\x7f\\]", raw), "Invalid release URL")
    url = urllib.parse.urlsplit(raw)
    require(url.hostname and url.username is None and url.password is None and not url.fragment
            and (url.scheme == "https" or (url.scheme == "http" and url.hostname in ("localhost", "127.0.0.1", "::1"))),
            "HTTPS or loopback URL required")
    return url.scheme, url.hostname, url.port


class Redirect(urllib.request.HTTPRedirectHandler):
    def __init__(self, source):
        self.origin = safe_url(source)

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        dest = safe_url(newurl)
        cdn = {"release-assets.githubusercontent.com", "objects.githubusercontent.com",
               "github-releases.githubusercontent.com"}
        require(dest == self.origin or (self.origin == ("https", "github.com", None)
                and dest[0] == "https" and dest[1] in cdn and dest[2] is None), "Unsafe redirect")
        if dest == ("https", "github.com", None):
            require(urllib.parse.urlsplit(newurl).path.startswith("/erskrayy/accordcode/releases/"),
                    "Unexpected release repository")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def request(url, offset=0):
    headers = {"User-Agent": "AccordCode-Release/2", "Accept-Encoding": "identity"}
    if offset:
        headers["Range"] = f"bytes={offset}-"
    return urllib.request.build_opener(Redirect(url)).open(
        urllib.request.Request(url, headers=headers), timeout=20)


def metadata(path, limit):
    if "://" not in path:
        return read(Path(path), limit)
    require(not urllib.parse.urlsplit(path).query, "Unexpected release URL query")
    with request(path) as r:
        raw = r.read(limit + 1)
        require(r.status == 200 and 0 < len(raw) <= limit, "Invalid release response")
        return raw


def signed(source):
    require_pins()
    raw = metadata(source, 65536)
    verify(raw, metadata(source + ".sig", 384))
    return validate(decode(raw))


def sync_dir(path):
    fd = os.open(path, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic(path, data=None, link=None, mode=0o600):
    temp = path.with_name(".ac-" + uuid.uuid4().hex)
    try:
        if link is not None:
            temp.symlink_to(link)
        else:
            with temp.open("xb") as f:
                f.write(data)
                os.fchmod(f.fileno(), mode)
                f.flush()
                os.fsync(f.fileno())
        os.replace(temp, path)
        sync_dir(path.parent)
    finally:
        temp.unlink(missing_ok=True)


def private(path):
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    s = path.lstat()
    require(stat.S_ISDIR(s.st_mode) and s.st_uid == os.getuid() and not s.st_mode & 0o022,
            "Unsafe installation directory: " + str(path))
    return path


@contextlib.contextmanager
def locked(directory):
    # Directory flock is released even after SIGKILL. Never delete someone else's lock.
    fd = os.open(private(directory), os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def download(url, info, cache):
    """Resume only into a private, content-addressed partial. Never append a 200 response."""
    total, sha = info["size"], info["sha256"]
    part = cache / (sha + ".part")
    if os.path.lexists(part):
        s = part.lstat()
        require(regular(part) and s.st_nlink == 1 and s.st_uid == os.getuid(), "Invalid download cache")
        if s.st_size >= total or "://" not in url:
            part.unlink()
    for attempt in range(3):
        offset = part.stat().st_size if part.exists() else 0
        try:
            if "://" in url:
                response = request(url, offset)
            else:
                path = Path(url)
                require(regular(path) and path.stat().st_size == total, "Local artifact size mismatch")
                response = path.open("rb")
                response.seek(offset)
            with response as src:
                status = getattr(src, "status", None)
                if status == 200:
                    offset = 0
                elif status is not None:
                    require(status == 206 and offset and
                            src.headers.get("Content-Range") == f"bytes {offset}-{total-1}/{total}",
                            "Invalid resume response")
                if status and src.headers.get("Content-Length"):
                    require(int(src.headers["Content-Length"]) == total - offset, "Invalid download size")
                with part.open("ab" if offset else "wb") as out:
                    deadline = time.monotonic() + 300
                    while block := src.read(65536):
                        require(time.monotonic() < deadline and out.tell() + len(block) <= total,
                                "Download exceeds limit")
                        out.write(block)
                    out.flush()
                    os.fsync(out.fileno())
            if part.stat().st_size < total:
                raise OSError("Truncated release download")
            if digest(part) != sha:
                part.unlink()
                raise ValueError("Artifact SHA-256 mismatch")
            return part
        except (OSError, http.client.HTTPException) as error:
            if attempt == 2:
                raise OSError("Download failed. Rerun to retry.") from error
            if getattr(error, "code", None) == 416:
                part.unlink(missing_ok=True)
            time.sleep(0.2 * (attempt + 1))


def unpack(archive, root, work):
    """Strict USTAR subset. Bound decompression before parsing any extensions."""
    out = work / "bundle"
    out.mkdir()
    required = LEGACY_FIXED | {"SHA256SUMS", "install.sh"}
    permitted = required | BROWSER_FILES
    seen = set()
    with gzip.open(archive, "rb") as data:
        remaining = (256 << 20) + 65536
        while True:
            header = data.read(512)
            require(len(header) == 512, "Truncated tar header")
            remaining -= 512
            if header == bytes(512):
                tail = data.read(65537)
                require(512 <= len(tail) <= 65536 and not any(tail), "Invalid tar terminator")
                break
            require(header[156:157] in (b"0", b"5") and header[257:263] == b"ustar\0",
                    "Unsupported tar member or extension")
            item = tarfile.TarInfo.frombuf(header, "utf8", "strict")
            require(item.name == root or item.name.startswith(root + "/"), "Wrong bundle root")
            name = item.name[len(root)+1:]
            require(name not in seen and item.size >= 0 and not item.linkname, "Duplicate or invalid member")
            seen.add(name)
            if item.isdir():
                require(name in ("", "desktop", "assets", "scripts") and item.size == 0, "Invalid directory")
                continue
            remaining -= (item.size + 511) // 512 * 512
            require(name in permitted and remaining >= 0 and item.size <= MAX_SIZE, "Unexpected/oversize file")
            dest = out / name
            dest.parent.mkdir(exist_ok=True)
            with dest.open("xb") as f:
                left = item.size
                while left:
                    block = data.read(min(left, 65536))
                    require(block, "Truncated tar member")
                    f.write(block)
                    left -= len(block)
            require(data.read(-item.size % 512) == bytes(-item.size % 512), "Invalid tar padding")
    require(required <= seen, "Incomplete Linux bundle")
    browser_members = seen & BROWSER_FILES
    require(not browser_members or browser_members == BROWSER_FILES, "Incomplete browser modules")
    require(read(out / "install.sh", 4096) == BUNDLE_SHIM, "Unexpected bundle installer entry point")
    expected = "".join(f"{digest(out / rel)}  {rel}\n" for rel in sorted(LEGACY_FIXED | browser_members))
    require(read(out / "SHA256SUMS", 4096) == expected.encode(), "Bundle member checksum mismatch")
    return out


def identity(root, m, target):
    workspace = tomllib.loads(read(root / "Cargo.toml", 65536).decode())["workspace"]
    details = workspace["metadata"]["accordcode"]
    require(workspace["package"]["version"] == m["version"] and type(details["release_epoch"]) is int
            and details["release_epoch"] == 1
            and type(details["build"]) is int and details["build"] == m["build"]
            and read(root / "revision", 41) == (m["revision"] + "\n").encode(),
            "Bundle build identity mismatch")
    require(m["build"] < BROWSER_MIN_BUILD or all((root / rel).is_file() for rel in BROWSER_FILES),
            "Browser modules required for this build")
    require(digest(root / "accordcode") == m["artifacts"][target]["sha256"]
            and (root / "accordcode").stat().st_size == m["artifacts"][target]["size"]
            and digest(root / "desktop/release_client.py") == m["artifacts"]["release_client.py"]["sha256"],
            "Mismatched CLI or installer in bundle")


def engine(binary, v, m=None):
    binary.chmod(0o755)
    def report(flag):
        return subprocess.check_output([str(binary.absolute()), flag], timeout=15, text=True,
                                       stdin=subprocess.DEVNULL, cwd=binary.parent).strip()
    require(re.fullmatch(rf"(?i)accordcode {re.escape(v)}(?: \(contract [0-9]+\))?", report("--version")),
            "Engine version mismatch")
    if m:
        require(report("--release-identity") == f'AccordCode {v} {m["build"]} {m["revision"]}',
                "Engine build or revision mismatch")


def record(m, name):
    return {k: m[k] for k in ("version", "build", "revision")} | {"sha256": m["artifacts"][name]["sha256"]}


def monotonic(new, old):
    require(version(new["version"]) >= version(old["version"]) and
            (new["build"] > old["build"] or new == old), "Rollback or reused build number")


def check_state(path, candidate):
    if os.path.lexists(path):
        old = decode(read(path, 1024))
        monotonic(candidate, old)
        return old


def install_layout(root):
    """Read the exact launcher locations stored by a managed installation."""
    root = Path(root).resolve()
    path = root / "install-layout.json"
    if not os.path.lexists(path):
        return None
    data = decode(read(path, 16384))
    require(type(data) is dict and set(data) == {"schema", "app", "bin", "menu"}
            and type(data["schema"]) is int and data["schema"] == 1, "Invalid installation layout")
    layout = {}
    for key in ("app", "bin", "menu"):
        value = data[key]
        require(isinstance(value, str) and not re.search(r"[\x00-\x1f\x7f]", value),
                "Invalid installation path")
        path = Path(value)
        require(path.is_absolute() and path.resolve() == path, "Noncanonical installation path")
        layout[key] = path
    require(root.parent == layout["app"] / "releases", "Installation layout does not match this generation")
    require(all(p != layout["app"] and layout["app"] not in p.parents
                for p in (layout["bin"], layout["menu"])), "Launcher inside generation storage")
    return layout


def source_build(root):
    """A local build number is a compatibility guard, not a signature."""
    path = Path(root) / "source-build.json"
    if not os.path.lexists(path):
        return None
    value = decode(read(path, 1024))
    require(type(value) is dict and set(value) == {"version", "build", "revision"}
            and type(value["build"]) is int and 0 <= value["build"] <= 2147483647
            and isinstance(value["revision"], str) and re.fullmatch("[0-9a-f]{40}", value["revision"]),
            "Invalid local build receipt")
    version(value["version"])
    return value


def check_source_floor(root, candidate):
    local = source_build(root)
    if local:
        require(version(candidate["version"]) >= version(local["version"])
                and candidate["build"] >= local["build"], "Cannot downgrade installed local build")
    return local


def standalone(args, source, m, current, build, revision):
    binary = args.binary.absolute()
    parent = binary.parent
    triple = args.target or host()
    name = f'accordcode-{m["version"]}-{triple}'
    require(name in m["artifacts"], "No release for this target")
    entry = m["artifacts"][name]
    url = sibling(source, name)
    candidate = record(m, name)
    require(version(m["version"]) >= version(current) and m["build"] >= build, "Older than running CLI")
    if build and m["build"] == build:
        require(m["revision"] == revision and m["version"] == current, "Conflicting running build")
    result = dict(current_version=current, latest_version=m["version"], build=m["build"],
                  revision=m["revision"], target=triple, download_url=url, sha256=entry["sha256"],
                  notes="", update_available=m["build"] > build)
    state = parent / (f".{binary.name}.release")
    floor = state / "installed"
    old = check_state(floor, candidate)
    if args.check:
        result["update_available"] &= old != candidate
    else:
        require(triple == host(), "Cannot install a foreign target")
        resolved = binary.resolve()
        require(resolved != Path("/usr/lib/accordcode/accordcode")
                and not (resolved.parent.parent.name == "releases" and (resolved.parent / "revision").exists())
                and not (resolved.parent / "install-method").exists(), "Use the matched installer or package manager")
        private(parent)
        with locked(state):
            require(not os.path.lexists(binary) or regular(binary), "Refusing a non-regular update target")
            old = check_state(floor, candidate)
            result["updated"] = False
            matching = (binary.is_file() and binary.stat().st_size == entry["size"]
                        and digest(binary) == entry["sha256"] and os.access(binary, os.X_OK))
            running = build and m["build"] == build and binary == args.running
            if running:
                require(matching, "Same build has a different binary")
            # A matching hash alone cannot attest a higher build number.
            if not (matching and (old == candidate or running)):
                part = download(url, entry, state)
                engine(part, m["version"], m)
                require(digest(part) == entry["sha256"], "Staged engine changed")
                if binary.exists():
                    backup = state / "previous"
                    atomic(backup, read(binary, MAX_SIZE), mode=0o700)
                # Write the high-water mark first. A crash here permits a retry of the
                # same signed release, but can never reopen the rollback window.
                atomic(floor, json.dumps(candidate).encode())
                os.replace(part, binary)
                sync_dir(parent)
                result["updated"] = True
            elif old != candidate:
                atomic(floor, json.dumps(candidate).encode())
            result["binary"] = str(binary)
    if args.json:
        print(json.dumps(result))
    else:
        print(f'AccordCode {m["version"]} build {m["build"]} ({m["revision"]})')
        if args.check:
            print("Update available:", "yes" if result["update_available"] else "no")
            print("Download URL:", url)
            print("SHA-256:", entry["sha256"])
        else:
            print("Updated" if result["updated"] else "Already installed", binary)


def menu_text(bindir, current):
    def escape(value):
        return str(value).replace(chr(92), chr(92)*2)
    arg = str(bindir / "accordcode-desktop").replace("%", "%%")
    for char in (chr(92), chr(34), chr(96), chr(36)):
        arg = arg.replace(char, chr(92) + char)
    return ('[Desktop Entry]\nType=Application\nName=AccordCode\nComment=Local coding agent\nExec="'
            + escape(arg) + '"\nIcon=' + escape(current / "assets/accordcode-logo.svg")
            + '\nTerminal=false\nCategories=Development;\nStartupWMClass=accordcode\n').encode()


def recover(app, paths):
    journal = app / ".transaction"
    if not os.path.lexists(journal):
        return
    tx = decode(read(journal, 16384))
    uid = tx["id"]
    require(re.fullmatch("[0-9a-f]{32}", uid), "Invalid transaction ID")
    current = app / "current"
    generation = app / "releases" / uid
    if current.is_symlink() and current.resolve() == generation:
        # The pointer is the sole commit point. Finish the durable receipt.
        if (generation / "release.json").exists():
            atomic(app / ".high-water", read(generation / "release.json", 1024))
    else:
        require(set(tx["paths"]) <= {str(p) for p in paths},
                "Rerun the interrupted installation with its original launcher directories")
        for value, kind in tx["paths"].items():
            path = Path(value)
            saved = app / "backups" / uid / path.name
            if kind == "absent":
                path.unlink(missing_ok=True)
            elif kind == "link":
                atomic(path, link=os.readlink(saved))
            elif kind == "file":
                atomic(path, read(saved, MAX_SIZE) if saved.stat().st_size else b"",
                       mode=stat.S_IMODE(saved.stat().st_mode))
            else:
                raise ValueError("Invalid backup state")
        if generation.is_dir():
            shutil.rmtree(generation)
    journal.unlink()
    sync_dir(app)


def commit(app, stage, paths):
    uid = uuid.uuid4().hex
    generation = app / "releases" / uid
    current = app / "current"
    changes = {}
    saved = private(private(app / "backups") / uid)
    for path, target in paths.items():
        private(path.parent)
        if path.is_symlink() and isinstance(target, Path) and os.readlink(path) == str(target):
            continue
        if path.is_symlink():
            atomic(saved / path.name, link=os.readlink(path))
            changes[str(path)] = "link"
        elif path.exists():
            require(regular(path) and path.stat().st_size <= MAX_SIZE, "Unsafe launcher")
            if isinstance(target, bytes) and path.read_bytes() == target:
                continue
            atomic(saved / path.name, path.read_bytes(), mode=stat.S_IMODE(path.stat().st_mode))
            changes[str(path)] = "file"
        else:
            changes[str(path)] = "absent"
    def same_file(p):
        installed = current / p.relative_to(stage)
        if installed.is_symlink() or not installed.exists():
            return False
        if p.is_dir():
            return installed.is_dir()
        return (regular(installed) and p.stat().st_mode == installed.stat().st_mode
                and digest(p) == digest(installed))

    if current.is_dir() and not changes and all(same_file(p) for p in stage.rglob("*")):
        saved.rmdir()
        print("Already installed:", current.resolve())
        return
    for folder, _, files in os.walk(stage, topdown=False):
        for name in files:
            with open(Path(folder) / name, "rb") as f:
                os.fsync(f.fileno())
        sync_dir(folder)
    sync_dir(saved.parent)
    atomic(app / ".transaction", json.dumps({"id": uid, "paths": changes}).encode())
    try:
        os.replace(stage, generation)
        sync_dir(generation.parent)
        for value in changes:
            path = Path(value)
            target = paths[path]
            if isinstance(target, Path):
                atomic(path, link=target)
            else:
                atomic(path, target, mode=0o644)
        atomic(current, link=Path("releases") / uid)
    finally:
        recover(app, paths)
    print("Installed:", generation)
    if changes:
        print("Launcher backups:", saved)
    else:
        saved.rmdir()


def build_source(args, work, m):
    root = work / "checkout"
    root.mkdir()
    if args.source:
        src = args.source.resolve()
        subprocess.run(["git", "diff", "--quiet", "HEAD", "--"], cwd=src, check=True)
        rev = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=src, text=True).strip()
    else:
        src = work / "git"
        subprocess.run(["git", "init", "-q", str(src)], check=True)
        ref = args.ref
        require(re.fullmatch(r"main|[a-f0-9]{40}|v?[0-9]+\.[0-9]+\.[0-9]+", ref), "Invalid ref")
        subprocess.run(["git", "-c", "protocol.file.allow=never", "-c", "http.sslVerify=true",
                        "-c", "core.hooksPath=/dev/null", "fetch", "--depth=1", "--", REPO, ref],
                       cwd=src, check=True)
        rev = subprocess.check_output(["git", "rev-parse", "FETCH_HEAD^{commit}"], cwd=src, text=True).strip()
        require(rev == m["revision"], "Git ref is not the signed revision")
    # Explicit trusted local source, or a revision authenticated above.
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["git", "archive", rev], cwd=src, stdout=archive, check=True)
        archive.seek(0)
        with tarfile.open(fileobj=archive) as t:
            for member in t:
                require(member.isdir() or member.isreg(), "Unexpected Git archive entry")
                require(not member.name.startswith("/") and ".." not in Path(member.name).parts, "Invalid source path")
                if member.isfile():
                    path = root / member.name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with path.open("xb") as f:
                        shutil.copyfileobj(t.extractfile(member), f)
                    path.chmod(member.mode & 0o755)
    workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
    v = workspace["package"]["version"]
    version(v)
    build = workspace.get("metadata", {}).get("accordcode", {}).get("build", 0)
    require(not args.version or v == args.version, "Requested source version mismatch")
    require(not m or (v == m["version"] and build == m["build"]), "Source identity mismatch")
    subprocess.run(["cargo", "build", "--release", "--locked", "--bin", "accordcode",
                    "--target-dir", str(work / "build")], check=True, cwd=root,
                   env=dict(os.environ, ACCORDCODE_BUILD=str(build), ACCORDCODE_REVISION=rev))
    shutil.copyfile(work / "build/release/accordcode", root / "accordcode")
    return root, rev, v


def matched(args, source):
    app, bindir, menu = args.app_dir, args.dir, args.menu
    current = app / "current"
    for path in (app, bindir, menu):
        require(not re.search(r"[\x00-\x1f\x7f]", str(path)), "Unsafe installation path")
    require(all(p != app and app not in p.parents for p in (bindir, menu)), "Launcher inside generation storage")
    if os.environ.get("ACCORDCODE_ALLOW_PARALLEL_INSTALL") != "1":
        method = Path("/usr/lib/accordcode/install-method")
        managed = method.exists() and method.read_text().strip() == "pacman"
        if shutil.which("pacman"):
            managed |= subprocess.run(["pacman", "-Q", "accordcode-desktop"], capture_output=True).returncode == 0
        require(not managed, "Update accordcode-desktop with pacman or your AUR helper")
    paths = {bindir / "accordcode": current / "accordcode",
             bindir / "accordcode-desktop": current / "desktop/desktop.py",
             menu / "accordcode.desktop": menu_text(bindir, current)}
    with locked(app):
        releases = private(app / "releases")
        require(not (app / ".install-lock").exists(), "Earlier installer lock exists")
        if os.path.lexists(current):
            require(current.is_symlink() and current.resolve().parent == releases and current.is_dir(),
                    "Unmanaged current pointer")
        recover(app, paths)
        layout = dict(app=app, bin=bindir, menu=menu)
        previous_layout = install_layout(current) if current.is_dir() else None
        require(previous_layout is None or previous_layout == layout,
                "Use the existing installation's launcher directories")
        require(not args.source or not ((app / ".high-water").exists() or (current / "release.json").exists()),
                "Use separate --app-dir, --dir and --menu-dir for a development source install")
        if args.cli_only:
            require(not (current / "desktop/desktop.py").exists(), "Update CLI and desktop together")
            paths = {bindir / "accordcode": current / "accordcode"}
        else:
            subprocess.run(["/usr/bin/python3", "-I", "-c",
                "import gi; gi.require_version('Gtk','3.0'); gi.require_version('WebKit2','4.1'); "
                "gi.require_version('AyatanaAppIndicator3','0.1'); from gi.repository import Gtk, WebKit2, AyatanaAppIndicator3"],
                check=True)
        m = None
        if not args.source:
            m = signed(source)
            v, rev = m["version"], m["revision"]
            require(not args.version or v == args.version, "Requested release version mismatch")
            name = f"AccordCode-{v}-linux-{platform.machine()}-signed.tar.gz"
            require(name in m["artifacts"], "No matching Linux release")
            candidate = record(m, name)
            check_state(app / ".high-water", candidate)
            check_state(current / "release.json", candidate)
            check_source_floor(current, candidate)
            if (current / "version").exists():
                installed = read(current / "version", 64).decode().strip()
                require(version(v) >= version(installed), "Cannot downgrade installed version")
            if args.bundle:
                require(args.bundle.name == name and not args.bundle.is_dir(), "Pass the signed archive itself")
        with tempfile.TemporaryDirectory(dir=app, prefix=".work-") as working:
            work = Path(working)
            stage = work / "stage"
            stage.mkdir()
            if args.source or args.ref:
                root, rev, v = build_source(args, work, m)
            else:
                cache = private(app / ".downloads")
                archive = download(sibling(source, name), m["artifacts"][name], cache)
                root = unpack(archive, name[:-7], work)
                identity(root, m, f"accordcode-{v}-{host()}")
                archive.unlink()
            shutil.copyfile(root / "accordcode", stage / "accordcode")
            (stage / "revision").write_text(rev + "\n")
            (stage / "version").write_text(v + "\n")
            (stage / "install-layout.json").write_text(json.dumps(
                {"schema": 1, **{key: str(path) for key, path in layout.items()}}, sort_keys=True))
            if args.source:
                workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
                build = workspace.get("metadata", {}).get("accordcode", {}).get("build", 0)
                require(type(build) is int and 0 <= build <= 2147483647, "Invalid source build")
                (stage / "source-build.json").write_text(json.dumps(
                    {"version": v, "build": build, "revision": rev}, sort_keys=True))
            if m:
                (stage / "release.json").write_text(json.dumps(candidate, sort_keys=True))
            engine(stage / "accordcode", v, m)
            if not args.cli_only:
                present_browser = {rel for rel in BROWSER_FILES if (root / rel).is_file()}
                require(not present_browser or present_browser == BROWSER_FILES, "Incomplete browser modules")
                for rel in sorted(LEGACY_FIXED | present_browser):
                    if not rel.startswith(("desktop/", "assets/")):
                        continue
                    if args.source and rel == "desktop/release_client.py" and not (root / rel).exists():
                        continue  # explicit pre-v2 source checkouts
                    dest = stage / rel
                    dest.parent.mkdir(exist_ok=True)
                    shutil.copyfile(root / rel, dest)
                    dest.chmod(0o755 if rel == "desktop/desktop.py" else 0o644)
                env = os.environ.copy()
                env.pop("ACCORDCODE_BIN", None)
                desktop = subprocess.check_output(["/usr/bin/python3", "-I", "-B", str(stage / "desktop/desktop.py"),
                                                   "--version"], env=env, text=True, timeout=15)
                require(v in desktop and rev in desktop, "Desktop identity mismatch")
            commit(app, stage, paths)
            print("Installed command:", bindir / "accordcode")
            if not args.cli_only:
                print("Quit running desktop windows and tray before starting", bindir / "accordcode-desktop")
            if shutil.which("accordcode") != str(bindir / "accordcode"):
                print("Check PATH precedence for", bindir)


def host():
    cpu = {"arm64": "aarch64", "amd64": "x86_64"}.get(platform.machine(), platform.machine())
    return cpu + ("-apple-darwin" if sys.platform == "darwin" else "-unknown-linux-gnu")


def sibling(source, name):
    if "://" in source:
        return urllib.parse.urljoin(source, name)
    return str(Path(source).with_name(name))


def main(cli=None):
    os.umask(0o077)
    data = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share"))
    parser = argparse.ArgumentParser(prog="accordcode update" if cli else "install.sh", allow_abbrev=False)
    parser.add_argument("--target")
    parser.add_argument("--manifest")
    if cli:
        current, build, revision, exe = cli
        parser.add_argument("--binary", type=Path, default=exe)
        parser.add_argument("--json", action="store_true")
        action = parser.add_mutually_exclusive_group()
        action.add_argument("--check", action="store_true")
        action.add_argument("--apply", "--update", action="store_true")
    else:
        parser.add_argument("--dir", type=Path, default=Path(os.environ.get("ACCORDCODE_INSTALL_DIR", Path.home()/".local/bin")))
        parser.add_argument("--app-dir", type=Path, default=data / "accordcode-app")
        parser.add_argument("--version")
        parser.add_argument("--menu-dir", type=Path, help="Desktop entry directory (preserve the existing path)")
        parser.add_argument("--cli-only", action="store_true")
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument("--bundle", type=Path, help="Local archive with adjacent signed manifest")
        mode.add_argument("--source", type=Path, help="Build explicitly trusted local Git checkout")
        mode.add_argument("--ref", help="Build a Git ref matching the signed revision")
        mode.add_argument("--base-url", help="Signed standalone CLI release directory")
        mode.add_argument("--release", help="Signed Linux manifest URL or local path")
    args = parser.parse_args()
    for flag in vars(args):
        opt = "--" + flag.replace("_", "-")
        require(sum(x.split("=", 1)[0] == opt for x in sys.argv[1:]) <= 1, "Duplicate " + opt)
    require(os.getuid() != 0 or (cli and not args.apply), "Use a normal user account")
    if cli:
        source = args.manifest or os.environ.get("ACCORDCODE_UPDATE_MANIFEST") or BASE + "/" + CLI_MANIFEST
        args.running = exe
        args.check = not args.apply
    else:
        args.menu = (args.menu_dir or data / "applications").expanduser().resolve()
        args.dir = args.dir.expanduser().resolve()
        args.app_dir = args.app_dir.expanduser().resolve()
        explicit = args.source or args.ref or args.release or args.bundle
        require(not (explicit and (args.manifest or args.target)), "Conflicting release sources")
        require(not (args.base_url and args.manifest), "Conflicting manifests")
        if args.manifest is not None:
            require(args.manifest, "Empty manifest source")
        if args.version:
            version(args.version)
        if args.bundle:
            if args.bundle.is_dir():
                # Legacy layout: authenticate the adjacent archive from scratch.
                # Never import, read or run the unpacked members.
                args.bundle = args.bundle.with_name(args.bundle.name + ".tar.gz")
            source = str(args.bundle.absolute().with_name(LINUX))
        elif explicit or not (args.manifest or args.base_url or args.target or os.environ.get("ACCORDCODE_UPDATE_MANIFEST")):
            source = args.release or BASE + "/" + LINUX
        else:
            source = args.manifest or os.environ.get("ACCORDCODE_UPDATE_MANIFEST")
            if args.base_url:
                suffix = f"-{args.version}" if args.version else ""
                source = args.base_url.rstrip("/") + f"/manifest{suffix}-v2.json"
            args.binary = args.dir / "accordcode"
            args.check = args.json = False
            current, build, revision = MIN_VERSION, 0, ""
            require(not args.cli_only, "Standalone mode is already CLI only")
            require(args.menu_dir is None, "--menu-dir applies to matched installations")
            require(source, "Pass --manifest or --base-url")
        if not hasattr(args, "binary"):
            require(sys.platform == "linux", "Linux required")
            return matched(args, source)
    source = source.removeprefix("file://")
    m = signed(source)
    require(cli or not args.version or args.version == m["version"], "Requested release version mismatch")
    standalone(args, source, m, current, build, revision)


def run(cli=None):
    def stop(*_):
        raise SystemExit(143)
    signal.signal(signal.SIGTERM, stop)
    try:
        main(cli)
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError, tarfile.TarError,
            EOFError, RecursionError, http.client.HTTPException) as e:
        sys.exit(f"AccordCode update refused: {e}")


if __name__ == "__main__":
    run(globals().get("_embedded"))
