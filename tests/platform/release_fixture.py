"""Private temporary Git repository, RSA keys and version-reporting fixture engine."""
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "desktop"))
import release_client as client

BUILD = 10021
ARCH = os.uname().machine
BUNDLE = "AccordCode-0.0.1-linux-" + ARCH + "-signed.tar.gz"
CLI = "accordcode-0.0.1-" + client.host()


def run(*cmd, **kw):
    return subprocess.run(cmd, text=True, capture_output=True, **kw)


def keypair(path):
    subprocess.run(["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:3072",
                    "-out", path], check=True, capture_output=True)
    subprocess.run(["openssl", "pkey", "-in", path, "-pubout", "-out", path.with_suffix(".pub")], check=True)


def sign(raw, key):
    return subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", key], input=raw)


class Fixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        base = cls.base = Path(temp.name)
        repo = cls.repo = base/"repo"
        for name in (client.FIXED - {"accordcode", "revision"}) | {"Cargo.lock", "rust-toolchain.toml",
                "scripts/package-linux.sh", "scripts/build-release.sh", "scripts/release.py",
                "android/app/src/main/java/su/accordcode/work/Updates.java"}:
            (repo/name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT/name, repo/name)
        cargo = repo/"Cargo.toml"
        cargo.write_text(re.sub(r"(?m)^build = [0-9]+$", f"build = {BUILD}", cargo.read_text()))
        cls.key = base/"test.key"
        keypair(cls.key)
        cls.tool = repo/"scripts/release.py"
        cls.installer = repo/"scripts/install.sh"
        cls.wrong = base/"wrong.key"
        keypair(cls.wrong)
        run(sys.executable, "-IB", cls.tool, "pin", cls.key.with_suffix(".pub"), check=True)
        # This fixture publishes its own signed client over the fake HTTP
        # transport. Mirror the post-publication bootstrap pin update, without
        # changing the real published client's hash in the source checkout.
        wrapper = cls.installer.read_text()
        wrapper, count = re.subn(r"(?m)^remote_client_sha=[a-f0-9]{64}$",
                                "remote_client_sha=" + client.digest(repo/"desktop/release_client.py"),
                                wrapper)
        if count != 1:
            raise AssertionError("Missing or ambiguous mock published-client pin")
        cls.installer.write_text(wrapper)

        for args in (["init", "-q"], ["config", "user.name", "Fixture"], ["config", "user.email", "test@example.invalid"],
                     ["add", "."], ["commit", "-qm", "immutable fixture"]):
            run("git", *args, cwd=repo, check=True)
        cls.rev = run("git", "rev-parse", "HEAD", cwd=repo, check=True).stdout.strip()
        (repo/"stray").write_text("never packaged")
        fake = base/"tools"
        fake.mkdir()
        (fake/"cargo").write_text("""#!/usr/bin/env python3
import os,pathlib,sys
if '--version' in sys.argv:
    print('cargo 1.99.1 (fixture)')
    sys.exit(0)
assert ('--frozen' in sys.argv or ('--locked' in sys.argv and os.environ.get('ACCORD_QA_LOCAL_SOURCE') == '1')) and not pathlib.Path('stray').exists()
out = pathlib.Path(sys.argv[sys.argv.index('--target-dir')+1])/'release/accordcode'
out.parent.mkdir(parents=True,exist_ok=True)
build,rev=os.environ['ACCORDCODE_BUILD'],os.environ['ACCORDCODE_REVISION']
out.write_text(f'''#!/bin/sh
if test "$1" = --release-identity; then echo "AccordCode 0.0.1 {build} {rev}"; else echo "accordcode 0.0.1 (contract 1)"; fi
''')
""")
        (fake/"rustc").write_text("#!/bin/sh\necho 'rustc 1.99.1 (fixture)'\n")
        for p in fake.iterdir():
            p.chmod(0o700)
        cls.buildenv = dict(os.environ, PATH=str(fake)+os.pathsep+os.environ["PATH"])
        cls.buildenv.pop("GITHUB_REF_TYPE", None)
        cls.original = base/"original"
        cls.package(cls.original)
        cls.seal(cls.original, cls.key)

    @classmethod
    def package(cls, dest, success=True):
        result = run("bash", cls.repo/"scripts/package-linux.sh", dest, env=cls.buildenv)
        if success and result.returncode:
            raise AssertionError(result.stdout+result.stderr)
        return result

    @classmethod
    def seal(cls, dest, key, success=True):
        result = run(sys.executable, "-IB", cls.tool, "sign", dest, "--key", key,
                     "--approve", client.digest(dest/"candidate.json"))
        if success and result.returncode:
            raise AssertionError(result.stdout+result.stderr)
        return result

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root/"home"
        self.home.mkdir()
        self.dist = self.root/"dist"
        shutil.copytree(self.original, self.dist)
        self.manifest = self.dist/client.LINUX
        self.archive = self.dist/BUNDLE
        self.data = json.loads(self.manifest.read_bytes())
        self.app = self.home/".local/share/accordcode-app"
        self.current = self.app/"current"
        self.env = dict(os.environ, HOME=str(self.home), XDG_DATA_HOME=str(self.home/".local/share"),
                        ACCORDCODE_ALLOW_PARALLEL_INSTALL="1")
        for key in ("ACCORDCODE_INSTALL_DIR", "ACCORDCODE_BIN", "ACCORDCODE_UPDATE_MANIFEST"):
            self.env.pop(key, None)

    def resign(self, raw=None, key=None):
        raw = raw if raw is not None else json.dumps(self.data).encode()
        self.manifest.write_bytes(raw)
        self.manifest.with_suffix(".json.sig").write_bytes(sign(raw, key or self.key))

    def install(self, *args, desktop=False, success=True, source=None):
        result = run("bash", self.installer, "--release", source or self.manifest,
                     *([] if desktop else ["--cli-only"]), *args, env=self.env)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
        return result
