#!/usr/bin/env python3
"""The public Android build and update-signing entry points fail closed."""
import os
from pathlib import Path
import subprocess
import sys
ROOT=Path(__file__).resolve().parents[2]
for command, env in (
    (["bash", str(ROOT/"android/build.sh")], {**os.environ,"ACCORD_ANDROID_RELEASE":"1"}),
    ([sys.executable,str(ROOT/"scripts/sign-android.py")], os.environ),
):
    result=subprocess.run(command,env=env,capture_output=True,text=True,check=False)
    assert result.returncode!=0 and "Android releases are paused" in result.stderr, result
workflow=(ROOT/".github/workflows/release.yml").read_text()
assert "accordcode-linux-unsigned-candidate" in workflow and "apk" not in workflow.lower()
print("PASS: Android build/sign paused; public release workflow Linux only")
