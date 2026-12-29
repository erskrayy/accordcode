"""Check official AccordCode source updates without exposing workspace data."""
import re
import subprocess
from urllib.request import HTTPRedirectHandler, Request, build_opener

SOURCE = "https://raw.githubusercontent.com/erskrayy/accordcode/main/Cargo.toml"
INSTALL_COMMAND = "curl -fsSL https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh | bash"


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
    latest = source_version(raw.decode("utf-8"))
    return current, latest, version(latest) > version(current)
