#!/usr/bin/env python3
"""Fail closed on any unfulfilled ABI import or dynamic dependency."""
import hashlib,json,re,shutil,subprocess,sys
from pathlib import Path
root=Path(sys.argv[1]);here=Path(sys.argv[2])
ccs={'arm64-v8a':sys.argv[3],'x86_64':sys.argv[4]}
system={'libc.so','libm.so','libdl.so','liblog.so','libandroid.so','libOpenSLES.so','libEGL.so','libGLESv2.so','libGLESv1_CM.so','libjnigraphics.so','libvulkan.so','libmediandk.so','libaaudio.so'}
def needed(p):
 return re.findall(r'\(NEEDED\).*?\[(.*?)\]',subprocess.check_output(['readelf','-dW',str(p)],text=True))
def symbols(p,undefined):
 output=subprocess.check_output(['readelf','--dyn-syms','-W',str(p)],text=True)
 found=set()
 for line in output.splitlines():
  fields=line.split()
  if len(fields)>=8 and fields[0].endswith(':'):
   if (fields[6]=='UND')==undefined:
    found.add(fields[7].split('@')[0])
 return found
all_pruned={}
for abi in ('arm64-v8a','x86_64'):
 lib=root/'lib'/abi
 shim=lib/'libjack.so.0.so'
 qemu=lib/'libaccordqemu.so'
 imports={s for s in symbols(qemu,True) if s.startswith('jack_')}
 exports={s for s in symbols(shim,False) if s.startswith('jack_')}
 if not imports or imports!=exports:raise ValueError(f'JACK ABI mismatch {abi}: {imports-exports=} {exports-imports=}')
 if needed(shim) or symbols(shim,True):raise ValueError(f'Shim {abi} is not freestanding')
 version=subprocess.check_output(['readelf','--version-info',str(shim)],text=True)
 if 'GLIBC' in version:raise ValueError('Unexpected glibc ABI')
 original=json.loads((root/'manifest'/f'{abi}.json').read_text())
 old={r['file']:r for r in original['files']}
 closure=set()
 def visit(name):
    if name in system or name in closure:return
    p=lib/name
    if not p.is_file():raise ValueError(f'Missing {name}')
    closure.add(name)
    for dep in needed(p):visit(dep)
 visit('libaccordqemu.so')
 visit('libaccordqemuimg.so')
 pruned=sorted(set(old)-closure)
 for f in pruned:(lib/f).unlink()
 all_pruned[abi]=pruned
 assert not any('libdb-18' in f for f in closure), 'Unexpected Berkeley DB dependency'
 records=[]
 for name in sorted(closure):
    p=lib/name
    r=old[name]
    if name==shim.name:
        r={'file':name,'source':'headless/accord-jack-disabled.c','replaces_original':old[name],
           'license':'MIT','compiler':subprocess.check_output([ccs[abi],'--version'],text=True).splitlines()[0],
           'source_sha256':hashlib.sha256((here/'accord-jack-disabled.c').read_bytes()).hexdigest()}
    r.update(sha256=hashlib.sha256(p.read_bytes()).hexdigest(),size=p.stat().st_size,needed=needed(p))
    records.append(r)
 original['files']=records
 original['headless_shim']={'imports':sorted(imports),'exports':sorted(exports),'pruned':pruned,
   'audio':'JACK is unavailable: jack_client_open always returns NULL with JackFailure | JackServerFailed. Headless-only; other audio backends remain if compiled in.'}
 (root/'manifest'/f'{abi}.json').write_text(json.dumps(original,indent=2)+'\n')
 print(abi,len(imports),'JACK imports/exports matched;',len(records),'ELF closure;', 'pruned:',','.join(pruned))
owners_file=root/'manifest'/'owners.json'
if owners_file.exists():
 owners=json.loads(owners_file.read_text())
 retained=json.loads((root/'manifest'/'x86_64.json').read_text())
 retained_sources={r['source'] for r in retained['files']}
 owners={k:v for k,v in owners.items() if k in retained_sources}
 owners['headless/accord-jack-disabled.c']='accord-headless-jack-unavailability-shim'
 owners_file.write_text(json.dumps(owners,indent=2)+'\n')
shipped_file=root/'manifest'/'shipped-packages.json'
if shipped_file.exists():
 shipped=json.loads(shipped_file.read_text())
 if owners_file.exists():
    keep=set(owners.values())|{'qemu-common'}
    shipped={p:v for p,v in shipped.items() if p in keep}
 else:
    for name in ('jack2','libdb','libsamplerate'):shipped.pop(name,None)
 shipped['accord-headless-jack-unavailability-shim']={'License':'MIT','Origin':'headless/accord-jack-disabled.c','NoDepend':'true'}
 shipped_file.write_text(json.dumps(shipped,indent=2)+'\n')
notes=root/'notices'/'accord-headless-jack-unavailability-shim'
notes.mkdir(parents=True,exist_ok=True)
for n in ('LICENSE','accord-jack-disabled.c'):
 shutil.copyfile(here/n,notes/n)
(root/'manifest'/'headless-shim-pruned.json').write_text(json.dumps(all_pruned,indent=2)+'\n')
