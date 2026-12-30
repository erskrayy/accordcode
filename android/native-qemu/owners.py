import argparse,subprocess,json,concurrent.futures,os
from pathlib import Path
parser=argparse.ArgumentParser()
parser.add_argument('--debs',type=Path,required=True)
parser.add_argument('--manifest',type=Path,required=True)
parser.add_argument('--output',type=Path,required=True)
args=parser.parse_args()
p=args.debs
manifest=json.loads(args.manifest.read_text())
names={r['source']:r for r in manifest['files']}
def inventory(deb):
  # dpkg lists archives without executing any package scripts
  out=subprocess.check_output(['dpkg-deb','-c',str(deb)],text=True)
  found=[]
  for l in out.splitlines():
    if ' ./' not in l:continue
    name=l.split(' ./',1)[1].split(' -> ',1)[0]
    if name in names:found.append(name)
  return deb.stem,found
owners={}
with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
 for p,files in pool.map(inventory,p.glob('*.deb')):
    for f in files:owners[f]=p
for f in names:
 if f not in owners:print('UNKNOWN',f)
allp=sorted(set(owners.values())|{'qemu-common'})
print('PACKAGES',len(allp),allp)
(args.output/'owners.json').write_text(json.dumps(owners,indent=2))
(args.output/'shipped-packages.json').write_text(json.dumps({p:manifest['packages'][p] for p in allp},indent=2))
