#!/usr/bin/env python3
"""Stage the exact immutable runtime from the owner's previously verified QA APK.
No keys, personal app data or signed APK contents outside allowlisted payload
directories are copied. The input hash pins the previously verified 10037 APK.
Run against a new staging checkout, never an installed app or device.
"""
import argparse
import hashlib
from pathlib import Path
import tempfile
from shutil import copyfileobj
from zipfile import ZipFile

BASELINE = 'c7d5685ed5db0cae00ce5906a7e40041a7df70d4fb1f09580515d0d5452a4023'
FAST_ASSETS = {
    'accordcode-linux-aarch64', 'engine.sha256', 'fast-image.qcow2',
    'fast-image.manifest', 'fast-packages.tar'
}

def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()

def target(name, root):
    key = Path(name)
    if any(p in ('..', '.') for p in key.parts) or key.is_absolute():
        raise ValueError('Unsafe ZIP path')
    if name.startswith(('lib/arm64-v8a/', 'lib/x86_64/')) and name.endswith('.so'):
        dest = root / 'jniLibs' / key.relative_to('lib')
    elif name.startswith(('assets/qemu-data/', 'assets/third-party-licenses/')):
        dest = root / key
    elif name.startswith('assets/embedded-guest/') and key.name in FAST_ASSETS and len(key.parts) == 3:
        dest = root / key
    else:
        return None
    if not dest.resolve().is_relative_to(root.resolve()):
        raise ValueError('Unsafe staged path')
    return dest

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('baseline_apk', type=Path)
    p.add_argument('staging_source', type=Path)
    args = p.parse_args()
    root = args.staging_source / 'android/app/src/main'
    if not (root / 'AndroidManifest.xml').is_file():
        p.error('Choose an extracted AccordCode source checkout')
    if sha(args.baseline_apk) != BASELINE:
        p.error('APK does not match the previously verified QA 10037')
    with ZipFile(args.baseline_apk) as z:
        selected = [(info, target(info.filename, root)) for info in z.infolist() if not info.is_dir()]
        selected = [(info,dest) for info,dest in selected if dest is not None]
        if len(selected) != 425 or len({d for _, d in selected}) != 425:
            p.error('Unexpected payload inventory')
        for info, dest in selected:
            if dest.exists():
                with z.open(info) as r:
                    if sha(dest) != hashlib.file_digest(r,'sha256').hexdigest():
                        p.error('Staging conflict: '+str(dest.relative_to(root)))
        for info, dest in selected:
            if dest.exists(): continue
            dest.parent.mkdir(parents=True,exist_ok=True)
            with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as out:
                temp = Path(out.name)
                try:
                    with z.open(info) as src:
                        copyfileobj(src,out)
                    out.flush()
                    temp.replace(dest)
                finally:
                    temp.unlink(missing_ok=True)
    print(f'{len(selected)} immutable payload entries staged from QA 10037')

if __name__ == '__main__':
    main()
