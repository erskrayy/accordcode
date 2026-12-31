#!/bin/bash
set -euo pipefail
exec /usr/bin/python3 - "$@" <<'PY'
import os, re, sys
project, name, stage = sys.argv[1:]
if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}", project):
    raise SystemExit("Invalid project")
if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name):
    raise SystemExit("Invalid filename")
if not re.fullmatch(r"\.accord-import-[0-9a-f]{16}", stage):
    raise SystemExit("Invalid temporary file")
flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
home = os.open("/home/accord", flags)
try:
    projects = os.open("Projects", flags, dir_fd=home)
    try:
        workspace = os.open(project, flags, dir_fd=projects)
        try:
            # Descriptor-relative, no overwrite, symlinks never traversed.
            import stat
            meta = os.stat(stage, dir_fd=home, follow_symlinks=False)
            if not stat.S_ISREG(meta.st_mode):
                raise SystemExit("Not a regular file")
            os.link(stage, name, src_dir_fd=home, dst_dir_fd=workspace, follow_symlinks=False)
        finally:
            os.close(workspace)
    finally:
        os.close(projects)
finally:
    os.unlink(stage, dir_fd=home)
    os.close(home)
PY
