#!/usr/bin/env python3
"""Exercise the CLI/result parser and no-sign smoke UI oracle, not the Android target."""
import importlib.util,os,pathlib,subprocess,tempfile,xml.etree.ElementTree as ET
P=pathlib.Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location('rotation',P/'adb-rotation.py')
rot=importlib.util.module_from_spec(spec);spec.loader.exec_module(rot)
def ui():
    root=ET.Element('hierarchy',rotation='1')
    for s in ('+ Add','Settings','This phone'):
        ET.SubElement(root,'node',{'text':s,'bounds':'[0,0][100,48]','enabled':'true','package':rot.PKG})
    return root
def bad(root):
    try:rot.check(root,1)
    except RuntimeError:return
    raise AssertionError('false UI pass')
rot.check(ui(),1)
for k,v in [('package','com.android.settings'),('enabled','false'),('bounds','[10,12][10,12]')]:
    r=ui();r[1].set(k,v);bad(r)
r=ui();r.set('rotation','0');bad(r)
with tempfile.TemporaryDirectory() as d:
    f=pathlib.Path(d)/'adb'
    f.write_text('''#!/bin/sh
shift 2
case "$*" in
get-state) echo device;;
"shell getprop ro.kernel.qemu"|"shell getprop ro.boot.qemu") echo "${VIRTUAL:-1}";;
"shell getprop sys.boot_completed") echo 1;;
"shell getprop ro.build.version.sdk") echo 35;;
"shell dumpsys package "*) echo "  versionCode=${INSTALLED_CODE:-10018} minSdk=26";;
"shell pm list instrumentation") echo "instrumentation:qa.accordcode.android.instrumentation/qa.accordcode.android.HostRunner (target=su.accordcode.agent.harnessqa)";;
"shell am instrument"*) printf "%s\\n" "$ORACLE";;
*) exit 7;;
esac
''');f.chmod(0o755)
    cases=[('ACCORD_QA rotation PASS',0,'1','rotation'),('INSTRUMENTATION_CODE: -1',1,'1','rotation'),
           ('ACCORD_QA rotation UNAVAILABLE reason',2,'1','rotation'),('ACCORD_QA rotation FAIL problem',1,'1','rotation'),
           ('ACCORD_QA split PASS',1,'1','rotation'),('ACCORD_QA rotation PASS',2,'0','rotation'),
           ('',2,'1','guest-cycle')]
    for oracle,expected,virtual,case in cases:
        env=dict(os.environ,PATH=d+':'+os.environ['PATH'],ANDROID_SERIAL='emulator-fake',QA_DISPOSABLE='YES',VIRTUAL=virtual,ORACLE=oracle)
        env.pop('QA_PRESEEDED_GUEST',None)
        env.pop('QA_TARGET_VERSION_CODE',None)
        env.pop('INSTALLED_CODE',None)
        r=subprocess.run(['bash',str(P/'run-existing.sh'),case],env=env,capture_output=True,text=True)
        assert r.returncode==expected,(oracle,r.returncode,r.stdout,r.stderr)
    # A stale or unexpected QA package must never run the instrumentation.
    for target,installed,expected in [('10016','10016',0),('10017','10016',2),('10016','10017',2),('10018','10018',0),('10018','10017',2),('10019','10019',2)]:
        env=dict(os.environ,PATH=d+':'+os.environ['PATH'],ANDROID_SERIAL='emulator-fake',QA_DISPOSABLE='YES',VIRTUAL='1',ORACLE='ACCORD_QA rotation PASS',QA_TARGET_VERSION_CODE=target,INSTALLED_CODE=installed)
        r=subprocess.run(['bash',str(P/'run-existing.sh'),'rotation'],env=env,capture_output=True,text=True)
        assert r.returncode==expected,(target,installed,r.returncode,r.stdout,r.stderr)
print('PASS 18 host driver/oracle controls (synthetic adb/UI; not Android acceptance)')
