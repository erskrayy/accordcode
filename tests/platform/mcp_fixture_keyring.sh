#!/bin/sh
# Test-only fixture: mount a strict dummy key helper in a private namespace.
# No system keyring, no real provider key, no changes to /usr/bin on the host.
set -eu
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -m 700 "$root/keys"
export MCP_FIXTURE_KEYS="$root/keys"
cat >"$root/secret-tool" <<'PY'
#!/usr/bin/python3
import os,re,sys,pathlib
args=sys.argv[1:];action=args[0];ref=args[-1]
if args[-4:-1]==['application','accordcode','reference'] and ref=='mcp-fixture-only' and action=='lookup':sys.stdout.write('dummy-mcp-provider-key');sys.exit(0)
if args[-4:-1]!=['application','accordcode-mcp','reference']:sys.exit(2)
if not re.fullmatch(r'mcp-v3-[0-9a-f]{32}-[0-9a-f]{32}',ref):sys.exit(1)
path=pathlib.Path(os.environ['MCP_FIXTURE_KEYS'])/ref
if action=='store':
 data=sys.stdin.buffer.read(8192);path.write_bytes(data);path.chmod(0o600)
elif action=='lookup':
 if not path.is_file():sys.exit(1)
 sys.stdout.buffer.write(path.read_bytes())
elif action=='clear':path.unlink(missing_ok=True)
else:sys.exit(2)
PY
cat >"$root/gdbus" <<'PY'
#!/usr/bin/python3
import os,re,sys,pathlib
m=re.search(r"'reference': '(mcp-v3-[0-9a-f]{32}-[0-9a-f]{32})'",' '.join(sys.argv[1:]))
if not m or "'application': 'accordcode-mcp'" not in ' '.join(sys.argv[1:]):sys.exit(1)
if (pathlib.Path(os.environ['MCP_FIXTURE_KEYS'])/m.group(1)).is_file():print("([objectpath '/fixture'], @ao [])")
else:print('(@ao [], @ao [])')
PY
chmod 700 "$root/secret-tool" "$root/gdbus"
bwrap --ro-bind / / --overlay-src /usr/bin --overlay-src "$root" --tmp-overlay /usr/bin --bind /tmp /tmp --dev /dev --proc /proc --unshare-all --share-net -- "$@"
