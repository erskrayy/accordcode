#!/usr/bin/env python3
"""Relocate the actual ELF dependency closure of verified Termux packages.
Do NOT run on unverified package contents. Output is for APK-installed nativeLibraryDir.
This is not an Android security-boundary workaround: only signed installed APK executable code.
"""
import argparse, hashlib, json, os, re, shutil, subprocess
from pathlib import Path

def inspect(path):
    result=subprocess.check_output(['readelf','-dW',str(path)],text=True)
    needed=re.findall(r'\(NEEDED\).*?\[(.*?)\]',result)
    soname=re.search(r'\(SONAME\).*?\[(.*?)\]',result)
    return needed, soname.group(1) if soname else None

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--unpack',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--patchelf',default='patchelf')
    parser.add_argument('--abi',choices=['arm64-v8a','x86_64'],required=True)
    parser.add_argument('--package-metadata',type=Path,required=True)
    args=parser.parse_args()
    pref=args.unpack/'data/data/com.termux/files/usr'
    output=args.output
    libout=output/'lib'/args.abi
    libout.mkdir(parents=True,exist_ok=True)
    # QEMU binaries are linked for Bionic, not Linux/glibc. Reject any host executable.
    binaries={'libaccordqemu.so': pref/'bin/qemu-system-aarch64', 'libaccordqemuimg.so':pref/'bin/qemu-img'}
    for path in binaries.values():
        hdr=subprocess.check_output(['readelf','-lW',str(path)],text=True)
        if '[Requesting program interpreter: /system/bin/linker64]' not in hdr:
            raise ValueError(f'Not a Bionic executable: {path}')
    system={'libc.so','libm.so','libdl.so','liblog.so','libandroid.so','libOpenSLES.so','libEGL.so','libGLESv2.so','libGLESv1_CM.so','libjnigraphics.so','libvulkan.so','libmediandk.so','libaaudio.so'}
    paths={}
    for d in [pref/'lib',pref/'lib/pulseaudio',pref/'lib/jack',pref/'lib/android']:
        if not d.is_dir():continue
        for f in d.glob('*.so*'):
            if f.is_file():
                paths.setdefault(f.name,f)
    files={}
    choices={}
    records=[]
    def visit(path,out,kind):
        path=path.resolve()
        if path in files:
            return files[path][0]
        files[path]=(out,kind)
        for name in inspect(path)[0]:
            if name in system:continue
            if name not in paths:
                raise ValueError(f'Missing non-system library: {name} required by {path}')
            found=paths[name].resolve()
            soname=inspect(found)[1] or name
            filename=soname if soname.endswith('.so') else soname+'.so'
            if not filename.startswith('lib'):
                raise ValueError(f'Invalid APK library name {filename}')
            choices[name]=visit(found,filename,'library')
        return out
    for name,path in binaries.items(): visit(path,name,'executable')
    names=[v[0] for v in files.values()]
    assert len(set(names))==len(names), 'conflicting output names'
    for path,(out,kind) in files.items():
        dst=libout/out
        shutil.copyfile(path,dst)
        needed,soname=inspect(path)
        patch=[args.patchelf,'--page-size','16384','--remove-rpath']
        if kind=='library':patch+=['--set-soname',out]
        for old in needed:
            if old not in system and choices[old]!=old:
                patch+=['--replace-needed',old,choices[old]]
        subprocess.run(patch+[str(dst)],check=True)
        dst.chmod(0o755)
        if out=='libslirp.so':
            # This one absolute Termux data path is not configurable by QEMU flags.
            # Keep the binary layout unchanged, replace a single NUL-terminated
            # literal with the app-private QEMU cwd's resolver config, NUL padded.
            old=b'/data/data/com.termux/files/usr/etc/resolv.conf\0'
            new=b'./resolv.conf\0'
            original=dst.read_bytes()
            if original.count(old)!=1:raise ValueError('Unexpected libslirp resolver path count')
            dst.write_bytes(original.replace(old,new.ljust(len(old),b'\0')))
        relocated=inspect(dst)[0]
        assert all(n in system or n in names for n in relocated),str(relocated)
        records.append(dict(source=str(path.relative_to(args.unpack.resolve())),file=out,
                            sha256=hashlib.sha256(dst.read_bytes()).hexdigest(),size=dst.stat().st_size,needed=relocated,
                            modification=('One exact NUL-terminated resolver path literal changed from /data/data/com.termux/files/usr/etc/resolv.conf to ./resolv.conf, NUL-padded in place.' if out=='libslirp.so' else None)))
    data=pref/'share/qemu'
    if not data.is_dir():raise ValueError('QEMU data directory not found')
    assets=output/'assets/qemu-data'
    if not assets.exists():
        assets.mkdir(parents=True)
        # Minimal AArch64 virt UEFI data, not x86/riscv/PowerPC firmware.
        for name in ('edk2-aarch64-code.fd','edk2-arm-vars.fd','edk2-licenses.txt','efi-virtio.rom','pxe-virtio.rom'):
            shutil.copyfile(data/name,assets/name)
        shutil.copytree(data/'keymaps',assets/'keymaps',symlinks=False)
    firmware=assets/'edk2-aarch64-code.fd'
    if not firmware.is_file():raise ValueError('AArch64 UEFI firmware missing')
    manifest=output/'manifest';manifest.mkdir(exist_ok=True)
    (manifest/(args.abi+'.json')).write_text(json.dumps({
        'abi':args.abi,'files':records,'packages':json.loads(args.package_metadata.read_text()),
        'assets':{str(f.relative_to(assets)):hashlib.sha256(f.read_bytes()).hexdigest() for f in sorted(assets.rglob('*')) if f.is_file()}
        },indent=2)+'\n')
    print(args.abi,len(records),sum(r['size'] for r in records))
if __name__=='__main__':main()
