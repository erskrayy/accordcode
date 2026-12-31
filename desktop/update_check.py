"""Check the same official release manifest as the Linux installer.

No workspace paths, tokens, installed revision, or provider data are sent.
Same-version builds may be private QA builds; a differing revision alone does
not prove a newer release. Never run the installer automatically.
"""
import json
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

MANIFEST = "https://github.com/erskrayy/accordcode/releases/latest/download/linux-install-manifest.json"
INSTALL_COMMAND = "curl -fsSL https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh | bash"


def update_instructions(root):
    """Do not turn a pacman-managed installation into a per-user curl install."""
    try:
        method = (Path(root) / "install-method").read_text(encoding="utf-8").strip()
    except OSError:
        method = ""
    if method == "pacman":
        return (
            "Update accordcode-desktop through your AUR helper or the updated "
            "AUR checkout (makepkg -si) when the package is available. Do not "
            "run the per-user curl installer.",
            None,
        )
    return ("Use the official installation command to update both CLI and Desktop.",
            INSTALL_COMMAND)


class ReleaseRedirect(HTTPRedirectHandler):
    """Follow HTTPS redirects only to the same GitHub release or its asset CDN."""
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        try:
            url = urlsplit(newurl)
        except ValueError:
            raise OSError("Unexpected update server redirect") from None
        release_path = re.fullmatch(
            r"/erskrayy/accordcode/releases/(?:latest/download|download/v?\d+\.\d+\.\d+)/linux-install-manifest\.json",
            url.path,
        )
        asset_path = re.fullmatch(
            r"/github-production-release-asset(?:-2e65be)?/[0-9]+/[0-9a-fA-F-]+",
            url.path,
        )
        # GitHub's older objects CDN includes the repository ID in the first
        # component, unlike the modern release-assets CDN.
        old_asset_path = re.fullmatch(
            r"/github-production-release-asset-[0-9]+/[0-9a-fA-F-]+", url.path,
        )
        valid = url.scheme == "https" and not url.fragment and (
            (url.netloc == "github.com" and release_path and not url.query)
            or (url.netloc in {"release-assets.githubusercontent.com", "objects.githubusercontent.com"}
                and (asset_path or old_asset_path))
        )
        if not valid or any(ord(char) < 33 or ord(char) == 127 for char in newurl):
            raise OSError("Unexpected update server redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def version(value):
    match = re.fullmatch(r"(\d{1,6})\.(\d{1,6})\.(\d{1,6})", value) if isinstance(value, str) else None
    if not match:
        raise ValueError("Unrecognized version")
    return tuple(map(int, match.groups()))


def revision(value):
    return isinstance(value, str) and bool(re.fullmatch(r"[0-9a-f]{40}", value))


def release_manifest(raw):
    """Match the Linux installer schema, including the archive identity."""
    def no_duplicates(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("Duplicate manifest field")
            result[key] = value
        return result

    if not 0 < len(raw) <= 65536:
        raise ValueError("Update manifest exceeds limit")
    manifest = json.loads(raw.decode("utf-8"), object_pairs_hook=no_duplicates)
    if not isinstance(manifest, dict):
        raise ValueError("Invalid Linux release manifest")
    ver = manifest.get("version")
    version(ver)
    epoch = manifest.get("release_epoch", 1)  # legacy schema 1 baseline
    if (type(epoch) is not int or epoch != 1
            or type(manifest.get("schema")) is not int or manifest["schema"] != 1
            or manifest.get("platform") != "linux-x86_64"
            or not revision(manifest.get("revision"))
            or not isinstance(manifest.get("sha256"), str)
            or not re.fullmatch(r"[0-9a-f]{64}", manifest["sha256"])
            or type(manifest.get("size")) is not int
            or not 0 < manifest["size"] <= 134217728
            or manifest.get("file") != f"AccordCode-{ver}-linux-x86_64.tar.gz"):
        raise ValueError("Invalid Linux release manifest")
    return manifest


@dataclass(frozen=True)
class UpdateResult:
    current: str
    latest: str
    current_revision: str | None
    latest_revision: str
    status: str

    @property
    def available(self):
        return self.status == "newer"

    @property
    def can_install(self):
        return self.status in {"newer", "different_build"}


def installed_revision(root):
    try:
        with (Path(root) / "revision").open("rb") as file:
            value = file.read(129).decode("ascii").strip()
    except (OSError, UnicodeError):
        return None
    return value if revision(value) else None


def check(binary, root=None):
    installed = subprocess.check_output([binary, "--version"], text=True, timeout=5).strip()
    match = re.fullmatch(r"(?i)accordcode (\d{1,6}\.\d{1,6}\.\d{1,6})(?: \(contract \d+\))?", installed)
    if not match:
        raise ValueError("Unrecognized installed version")
    current = match.group(1)
    local_revision = installed_revision(root if root is not None else Path(binary).parent)
    request = Request(MANIFEST, headers={"User-Agent": "AccordCode-Desktop-Update", "Accept": "application/json"})
    with build_opener(ReleaseRedirect()).open(request, timeout=8) as response:
        manifest = release_manifest(response.read(65537))
    latest = manifest["version"]
    latest_revision = manifest["revision"]
    if version(latest) > version(current):
        status = "newer"
    elif version(latest) < version(current):
        status = "ahead"
    elif local_revision is None:
        status = "unknown_revision"
    elif local_revision != latest_revision:
        status = "different_build"
    else:
        status = "current"
    return UpdateResult(current, latest, local_revision, latest_revision, status)
