import gzip,re,os,hashlib,subprocess,json,concurrent.futures,sys
from pathlib import Path
BASE='https://packages.termux.dev/apt/termux-main/'
arch=sys.argv[1]
assert arch in ('aarch64','x86_64')
# Fail on signature/hash mismatch.
if not Path('autobuild-key.gpg').is_file():
    raise RuntimeError('Official pinned Termux key file missing')
gpg_home=Path('verify-keyring')
gpg_home.mkdir(mode=0o700,exist_ok=True)
subprocess.run(['gpg','--homedir',str(gpg_home),'--batch','--import','autobuild-key.gpg'],check=True)
verify=subprocess.run(['gpg','--homedir',str(gpg_home),'--batch','--status-fd','1','--verify','InRelease'],text=True,capture_output=True,check=True)
assert 'VALIDSIG CC72CF8BA7DBFA0182877D045A897D96E57CF20C ' in verify.stdout, 'Wrong signing key'

idx=Path(arch+'.gz')
hash_line=re.search(r'^ ([0-9a-f]{64}) +\d+ main/binary-'+arch+r'/Packages.gz$',Path('InRelease').read_text(),re.M).group(1)
assert hashlib.sha256(idx.read_bytes()).hexdigest()==hash_line
pkgs={}
for stanza in gzip.decompress(idx.read_bytes()).decode().split('\n\n'):
    d=dict(l.split(': ',1) for l in stanza.splitlines() if re.match(r'^[\w-]+: ',l))
    if 'Package' in d: pkgs[d['Package']]=d
want={}
def add(p):
    if p in want:return
    d=pkgs[p];want[p]=d
    for deps in (d.get('Depends','')+','+d.get('Pre-Depends','')).split(','):
        if not deps.strip():continue
        dep=re.split(r'\s|\|',deps.strip())[0]
        if dep not in pkgs:
            raise ValueError((p,dep,deps))
        add(dep)
for p in ('qemu-system-aarch64-headless','qemu-utils'):add(p)
print(arch,len(want),sum(int(d['Size']) for d in want.values())//1024**2,flush=True)
root=Path(arch); root.mkdir(exist_ok=True)
def dl(item):
    p,d=item
    f=root/(p+'.deb')
    if not f.exists() or hashlib.sha256(f.read_bytes()).hexdigest()!=d['SHA256']:
        subprocess.run(['curl','-fSsL','--max-time','120','--retry','2',BASE+d['Filename'],'-o',str(f)],check=True)
    assert hashlib.sha256(f.read_bytes()).hexdigest()==d['SHA256']
    print(p,flush=True)
with concurrent.futures.ThreadPoolExecutor(max_workers=16) as ex:list(ex.map(dl,want.items()))
for p in want:
    subprocess.run(['dpkg-deb','-x',str(root/(p+'.deb')),str(root/'unpack')],check=True)
(root/'packages.json').write_text(json.dumps(want,indent=2))
