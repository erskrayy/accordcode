"""Read-only check using the same pinned client as the installer and CLI."""
import os
import platform
import re
import shlex
import subprocess
from dataclasses import dataclass
from pathlib import Path

import release_client as trust
from release_client import version

MANIFEST = trust.BASE + "/" + trust.LINUX


def revision(value):
    return isinstance(value, str) and bool(re.fullmatch(r"[0-9a-f]{40}", value))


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
    root = Path(root).resolve()
    try:
        layout = trust.install_layout(root)
    except (OSError, ValueError, TypeError, KeyError):
        return ("Installation paths could not be verified. Use the original installer with your existing paths.", None)
    if layout is None:
        # Legacy installs have no receipt. Only infer known default paths if the
        # actual launcher resolves to this exact generation; never create a second copy.
        data = Path(os.environ.get("XDG_DATA_HOME", Path.home()/".local/share")).resolve()
        app = data/"accordcode-app"
        bindir = Path.home()/".local/bin"
        if root.parent != app/"releases" or (bindir/"accordcode").resolve() != root/"accordcode":
            return ("Existing installation paths are unknown. Use the original installer with your existing paths.", None)
        layout = dict(app=app, bin=bindir.resolve(), menu=(data/"applications").resolve())
    args = ["python3", "-I", "-B", str(root/"desktop/release_client.py"),
            "--app-dir", str(layout["app"]), "--dir", str(layout["bin"]),
            "--menu-dir", str(layout["menu"])]
    return ("Update both CLI and Desktop in their existing installation.", shlex.join(args))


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
    folder = Path(root) if root is not None else Path(binary).parent
    manifest = trust.signed(MANIFEST)
    latest = manifest["version"]
    latest_revision = manifest["revision"]
    name = f"AccordCode-{latest}-linux-{platform.machine()}-signed.tar.gz"
    trust.require(name in manifest["artifacts"], "Missing desktop bundle")
    candidate = trust.record(manifest, name)
    receipt = trust.check_state(folder/"release.json", candidate)
    local = trust.check_source_floor(folder, candidate)
    if folder.resolve().parent.name == "releases":
        trust.check_state(folder.resolve().parents[1]/".high-water", candidate)
    if version(latest) < version(current):
        status = "ahead"
    elif version(latest) > version(current) or ((receipt or local) and (receipt or local)["build"] < manifest["build"]):
        status = "newer"
    elif local_revision is None:
        status = "unknown_revision"
    elif local_revision != latest_revision:
        status = "different_build"
    else:
        status = "current"
    return UpdateResult(current, latest, local_revision, latest_revision, status)
