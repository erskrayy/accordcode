#!/usr/bin/env python3
"""Boot the project's real ARM64 Debian image twice under TCG (Linux host).

Only the read-only pinned image, two generated CIDATA seeds, temporary overlays
and a synthetic provisioning worker are used. No phone, private credentials,
network access from the guest or actual engine install. Requires JDK (javac,
java), qemu-system-aarch64 and qemu-img. The script never modifies the base
image; on failures --keep retains disposable diagnostics. Package root must
contain android/, android-linux/ and a Git checkout of the prepatch version
or provide --original-user-data.
"""
import argparse,os,time,subprocess,tempfile,shutil,json,hashlib
from pathlib import Path
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument("--repo",type=Path,default=Path.cwd())
parser.add_argument("--image",type=Path,required=True,help="pinned Debian qcow2; checked against project manifest")
parser.add_argument("--firmware",type=Path,required=True,help="AAVMF_CODE.fd or tested edk2-aarch64-code.fd")
parser.add_argument("--qemu-data",type=Path)
parser.add_argument("--qemu-system",default="qemu-system-aarch64")
parser.add_argument("--qemu-img",default="qemu-img")
parser.add_argument("--original-user-data",type=Path)
parser.add_argument("--keep",action="store_true",help="retain disposable disks/seed/logs for diagnosis")
args=parser.parse_args()
repo=args.repo.resolve(); image=args.image.resolve(); firmware=args.firmware.resolve()
p=json.loads((repo/'android-linux/guest/runtime-manifest.json').read_text())['image']
if image.stat().st_size != p['size']: raise SystemExit("Wrong guest base image size")
with image.open('rb') as f:
    h=hashlib.sha512()
    while chunk:=f.read(1024*1024): h.update(chunk)
if h.hexdigest()!=p['sha512']: raise SystemExit("Wrong guest image SHA512")
if not firmware.is_file(): raise SystemExit("UEFI firmware missing")
original=(args.original_user_data.read_text() if args.original_user_data else
          subprocess.check_output(['git','-C',str(repo),'show','2f97c99792d6e92880daa39552f9c4dc77b1bc52:android-linux/guest/user-data']).decode())
env=os.environ.copy()
temp=None if args.keep else tempfile.TemporaryDirectory(prefix="accord-guest-repair-")
work=Path(tempfile.mkdtemp(prefix="accord-guest-repair-") if args.keep else temp.name)
print('temporary fixture',work,flush=True)
classes=work/'classes';classes.mkdir(); source=repo/'android/app/src/main/java/su/accordcode/work'
subprocess.run(['javac','-d',str(classes),str(source/'RuntimeFiles.java'),str(source/'Cidata.java'),str(repo/'android/tests/RuntimeTest.java')],check=True)
disk=work/'disk.qcow2'
subprocess.run([args.qemu_img,'create','-f','qcow2','-F','qcow2','-b',str(image),str(disk)],env=env,check=True)
subprocess.run([args.qemu_img,'resize',str(disk),'8G'],env=env,check=True)
def boot(n):
    stage=work/f'boot{n}';stage.mkdir()
    old=original
    new=(repo/'android-linux/guest/user-data').read_text()
    # Markers indicate which bootcmd cloud-init actually chose; all systemd ordering and shell remain original.
    config=old if n==1 else new
    config=config.replace('    set -eu\n','    set -eu\n    echo "FIXTURE_BOOTCMD_'+str(n)+'" > /dev/ttyAMA0\n',1)
    (stage/'user-data').write_text(config)
    (stage/'meta-data').write_text('instance-id: accord-same-instance-test\nlocal-hostname: accordcode\n')
    script="""#!/bin/bash
set -euo pipefail
test "$(uname -m)" = aarch64
test -c /dev/virtio-ports/accordcode.bootstrap
test -f /run/accord-seed/user-data
D=/home/accord/Projects/accord-qa
""" + ("""mkdir -p "$D"
echo 'durable-sentinel-1' > "$D/marker"
chown -R accord:accord "$D"
sync
""" if n==1 else """test "$(cat "$D/marker")" = 'durable-sentinel-1'
test "$(cat /var/lib/cloud/data/instance-id)" = 'accord-same-instance-test'
""") + 'timeout 5 sh -c \'printf "%s\\n" "$1" > /dev/virtio-ports/accordcode.bootstrap\' _ \'{"version":1,"status":"progress","phase":"test-boot-'+str(n)+'-ok"}\'\n' + 'systemctl --no-block poweroff\n'
    (stage/'provision.sh').write_text(script)
    seed=stage/'seed.img'
    subprocess.run(['java','-cp',str(classes),'su.accordcode.work.RuntimeTest','seed',str(seed),*(str(stage/f) for f in ('user-data','meta-data','provision.sh'))],check=True)
    port=stage/'status.txt'
    vm=[args.qemu_system,'-machine','virt,gic-version=2','-accel','tcg,thread=multi,split-wx=on','-cpu','cortex-a72','-smp','2','-m','1024','-nodefaults','-display','none','-no-reboot',*(['-L',str(args.qemu_data.resolve())] if args.qemu_data else []),'-bios',str(firmware),'-drive',f'if=none,format=qcow2,id=root,file={disk}','-device','virtio-blk-device,drive=root,bootindex=1','-drive',f'if=none,format=raw,readonly=on,id=seed,file={seed}','-device','virtio-blk-device,drive=seed','-netdev','user,id=n0,restrict=on','-device','virtio-net-device,netdev=n0','-chardev',f'file,id=bootstrap,path={port}','-device','virtio-serial-device','-device','virtserialport,chardev=bootstrap,name=accordcode.bootstrap','-serial','stdio','-monitor','none']
    start=time.monotonic()
    with (stage/'console.log').open('wb') as con:
        proc=subprocess.Popen(vm,env=env,stdout=con,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL)
        try:code=proc.wait(timeout=260)
        except subprocess.TimeoutExpired:proc.terminate();proc.wait(timeout=8);raise
    status=port.read_text() if port.is_file() else ''
    console=(stage/'console.log').read_text(errors='replace')
    print(n,round(time.monotonic()-start,1),'secs', 'rc=',code, 'bootcmd1=', 'FIXTURE_BOOTCMD_1' in console, 'bootcmd2=', 'FIXTURE_BOOTCMD_2' in console, 'status=',repr(status), flush=True)
    frames=[json.loads(line) for line in status.splitlines() if line.strip()]
    expected={'version':1,'status':'progress','phase':f'test-boot-{n}-ok'}
    if code or expected not in frames or f'FIXTURE_BOOTCMD_{n}' not in console:
        raise RuntimeError(f'boot {n} failed: missing expected bootcmd, protocol frame or clean shutdown')
boot(1);boot(2)
print('PASS: repaired seed worker invoked on same identity, marker preserved across clean restart.',flush=True)
