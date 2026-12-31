"""Check official AccordCode source updates without exposing workspace data."""
import re
import tomllib
import subprocess
from pathlib import Path
from urllib.request import HTTPRedirectHandler, Request, build_opener

SOURCE = "https://raw.githubusercontent.com/erskrayy/accordcode/main/Cargo.toml"
INSTALL_COMMAND = "curl -fsSL https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh | bash"


def update_instructions(root):
    """Do not turn a pacman-managed installation into a per-user curl install."""
    try:
        method = (Path(root) / "install-method").read_text(encoding="utf-8").strip()
    except OSError:
        method = ""
    if method == "pacman":
        return (
            "A newer upstream version exists. Update accordcode-desktop through "
            "your AUR helper or the updated AUR checkout (makepkg -si) when the "
            "package is available. Do not run the per-user curl installer.",
            None,
        )
    return ("Use the official installation command to update both CLI and Desktop.", INSTALL_COMMAND)


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise OSError("Unexpected update server redirect")


def version(value):
    match = re.fullmatch(r"(\d{1,6})\.(\d{1,6})\.(\d{1,6})", value)
    if not match:
        raise ValueError("Unrecognized version")
    return tuple(map(int, match.groups()))


def source_version(manifest):
    # Only the workspace.package version, not a dependency version.
    section = re.search(r"(?ms)^\[workspace\.package\]\s*\n(.*?)(?=^\[|\Z)", manifest)
    if not section:
        raise ValueError("Missing workspace package")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"\s*$', section.group(1))
    if not match:
        raise ValueError("Missing workspace version")
    version(match.group(1))
    return match.group(1)


def check(binary):
    installed = subprocess.check_output([binary, "--version"], text=True, timeout=5).strip()
    match = re.search(r"(?i)^accordcode (\d+\.\d+\.\d+)(?:\s|$)", installed)
    if not match:
        raise ValueError("Unrecognized installed version")
    current = match.group(1)
    request = Request(SOURCE, headers={"User-Agent": "AccordCode-Desktop-Update"})
    with build_opener(NoRedirect()).open(request, timeout=8) as response:
        raw = response.read(65537)
    if len(raw) > 65536:
        raise ValueError("Update manifest exceeds limit")
    manifest = raw.decode("utf-8")
    workspace = tomllib.loads(manifest)["workspace"]
    epoch = workspace.get("metadata", {}).get("accordcode", {}).get("release_epoch")
    if epoch != 1:
        # The previous series has numerically larger versions.
        return current, current, False
    latest = source_version(manifest)
    return current, latest, version(latest) > version(current)
