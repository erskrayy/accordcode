import argparse,json,pathlib,re,shlex,subprocess,hashlib,concurrent.futures
parser=argparse.ArgumentParser(description="Download simple upstream source URLs/hashes from pinned Termux packaging recipes. Complex recipes are documented in the final source lock and need separate handling.")
parser.add_argument('--recipe-dir',type=pathlib.Path,required=True)
parser.add_argument('--package-manifest',type=pathlib.Path,required=True)
parser.add_argument('--output',type=pathlib.Path,required=True)
args=parser.parse_args()
base=args.recipe_dir/'packages'
out=args.output;out.mkdir(parents=True,exist_ok=True)
j=json.loads(args.package_manifest.read_text())
maps={'qemu-system-aarch64-headless':'qemu-system-x86-64-headless','libdw':'libelf','qemu-utils':'qemu-system-x86-64-headless','qemu-common':'qemu-system-x86-64-headless'}
def get(s,k):
  m=re.search(r'^'+re.escape(k)+r'=(.*)$',s,re.M)
  if not m:return None
  x=m.group(1).strip()
  return x.strip('"\'')
def expand(u,vars):
  def x(m):
    k=m.group(1) or m.group(2)
    if k in vars:return vars[k]
    if k.endswith('%.*'):return vars[k[:-3]].rsplit('.',1)[0]
    if k.endswith('//./_'):return vars[k[:-5]].replace('.','_')
    if k.endswith(':2'):return vars[k[:-2]][2:]
    if k.endswith('#*really'):return vars[k[:-8]].split('really')[-1]
    raise ValueError(k)
  return re.sub(r'\$\{([^}]+)\}|\$([A-Za-z_][A-Za-z_0-9]*)',x,u)
manifest={}
for p,d in j.items():
 n=maps.get(p,p)
 f=base/n/'build.sh'
 if not f.exists():
    fs=list(base.glob('*/'+p+'.subpackage.sh'))
    if fs:f=fs[0].parent/'build.sh';n=f.parent.name
 if not f.exists():manifest[p]={'error':'missing recipe'};continue
 s=f.read_text(); version=get(s,'TERMUX_PKG_VERSION'); license=get(s,'TERMUX_PKG_LICENSE'); url=get(s,'TERMUX_PKG_SRCURL'); h=get(s,'TERMUX_PKG_SHA256')
 record={'recipe':str(f.relative_to(base.parent)),'version':d['Version'],'declared_version':version,'license':license}
 manifest[p]=record
 if not url and get(s,'TERMUX_PKG_SKIP_SRC_EXTRACT')=='true':record['source']='included in recipe snapshot';continue
 if n=='libc++':record['error']='NDK prebuilt runtime, notice and exact LLVM source mapping pending';continue
 if not url or not h or url.startswith('(') or h.startswith('('):
    record['error']='needs manual source resolution';continue
 try:
    u=expand(url,{'TERMUX_PKG_VERSION':version})
    if u.startswith('http://'):u='https://'+u[len('http://'):]
    if not u.startswith('https://') or not re.fullmatch('[a-f0-9]{64}',h):raise ValueError('bad source/hash')
    filename=n+'-'+u.rsplit('/',1)[1]
    if n=='qemu-system-x86-64-headless':filename='qemu-11.1.4.tar.xz'
    record.update(url=u,sha256=h,archive=filename)
 except Exception as e:record['error']=str(e)
(out/'source-lock.json').write_text(json.dumps(manifest,indent=2))
tasks={v['archive']:v for v in manifest.values() if 'archive' in v}
def dl(item):
 filename,r=item
 f=out/filename
 if f.exists() and hashlib.sha256(f.read_bytes()).hexdigest()==r['sha256']:return (filename,'verified (cached)')
 try:
  subprocess.run(['curl','--proto','=https','-fSsL','--max-time','120','--retry','1',r['url'],'-o',str(f)],check=True)
  got=hashlib.sha256(f.read_bytes()).hexdigest()
  if got!=r['sha256']:f.unlink();return(filename,'HASH MISMATCH '+got)
  return(filename,'verified')
 except Exception as e:
  f.unlink(missing_ok=True);return(filename,'FAILED '+str(e))
results={}
with concurrent.futures.ThreadPoolExecutor(max_workers=12) as ex:
 for filename,status in ex.map(dl,tasks.items()):
  results[filename]=status;print(filename,status,flush=True)
(out/'source-results.json').write_text(json.dumps(results,indent=2))
