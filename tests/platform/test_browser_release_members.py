"""The signed-updater allowlist admits exactly complete old or current browser bundles."""
import hashlib
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
import release_client as client


class BrowserRelease(unittest.TestCase):
    def archive(self, root, members, build=10031):
        archive = root/"test.tar.gz"
        prefix="AccordCode-fixture"
        payload={name:("fixture:"+name).encode() for name in members}
        payload["Cargo.toml"] = (f'[workspace.package]\nversion = "0.0.1"\n[workspace.metadata.accordcode]\nrelease_epoch = 1\nbuild = {build}\n').encode()
        revision="a"*40
        payload["revision"]=(revision+"\n").encode()
        manifest={"version":"0.0.1","build":build,"revision":revision,
                  "artifacts":{"engine":{"size":len(payload["accordcode"]),"sha256":hashlib.sha256(payload["accordcode"]).hexdigest()},
                  "release_client.py":{"sha256":hashlib.sha256(payload["desktop/release_client.py"]).hexdigest()}}}
        payload["SHA256SUMS"]="".join(f"{hashlib.sha256(payload[name]).hexdigest()}  {name}\n" for name in sorted(members)).encode()
        payload["install.sh"]=client.BUNDLE_SHIM
        with tarfile.open(archive,"w:gz",format=tarfile.USTAR_FORMAT) as tar:
            for name,data in sorted(payload.items()):
                entry=tarfile.TarInfo(prefix+"/"+name)
                entry.size=len(data)
                tar.addfile(entry,io.BytesIO(data))
        return archive,prefix,manifest

    def test_legacy_and_new(self):
        for members,build in [(client.LEGACY_FIXED,10031),(client.FIXED,10032)]:
            with self.subTest(build=build),tempfile.TemporaryDirectory() as work:
                path=Path(work)
                archive,prefix,manifest=self.archive(path,members,build)
                unpacked=client.unpack(archive,prefix,path)
                client.identity(unpacked,manifest,"engine")
                self.assertEqual({name for name in client.BROWSER_FILES if (unpacked/name).is_file()},members&client.BROWSER_FILES)

    def test_partial_or_unlisted_rejected(self):
        for members in [client.LEGACY_FIXED|{next(iter(client.BROWSER_FILES))},
                        client.FIXED|{"desktop/unknown.py"}]:
            with self.subTest(members=members),tempfile.TemporaryDirectory() as work:
                path=Path(work);archive,prefix,_=self.archive(path,members)
                with self.assertRaises(ValueError):
                    client.unpack(archive,prefix,path)

    def test_current_build_without_browser_rejected(self):
        with tempfile.TemporaryDirectory() as work:
            path=Path(work);archive,prefix,manifest=self.archive(path,client.LEGACY_FIXED,10032)
            unpacked=client.unpack(archive,prefix,path)
            with self.assertRaisesRegex(ValueError,"Browser modules required"):
                client.identity(unpacked,manifest,"engine")

if __name__=="__main__":
    unittest.main()
