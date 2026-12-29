#!/usr/bin/env python3
import hashlib, json, pathlib, sys, gzip, lzma
root=pathlib.Path(sys.argv[1] if len(sys.argv)>1 else 'corresponding-source')
lock=json.loads((root/'source-lock.json').read_text())
errors=[]
count=0
def verify(file,sha):
 global count
 p=root/file
 if not p.is_file():errors.append('missing '+str(file));return
 h=hashlib.sha256(p.read_bytes()).hexdigest()
 if h!=sha:errors.append('hash mismatch '+str(file));return
 count+=1
for pkg,d in lock.items():
 if 'archive' in d and (root/d['archive']).is_file():verify(d['archive'],d['sha256'])
 elif 'archive' in d and not d.get('verified_source_tree_alternatives'):errors.append('missing recipe archive '+pkg)
 for rec in d.get('verified_archives',[]):verify(rec['file'],rec['sha256'])
 if 'verified_git' in d:verify(d['verified_git']['archive'],d['verified_git']['sha256'])
 if 'verified_source_tree_alternatives' in d:
    for f in d['verified_source_tree_alternatives']:
        verify(f['archive'],f['sha256'])
        p=root/f['archive']
        reader=gzip.open if p.suffix=='.gz' else lzma.open
        h=hashlib.sha256()
        with reader(p,'rb') as stream:
            for b in iter(lambda:stream.read(1024**2),b''):h.update(b)
        if h.hexdigest()!=d['decompressed_tar_sha256']:errors.append('source tree tar mismatch '+str(p))
print(count,'archive hash records checked')
if errors:
 print('\n'.join(errors),file=sys.stderr);sys.exit(1)
print('All recorded local source archives match.')
