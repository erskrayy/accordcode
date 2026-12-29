#!/usr/bin/env bash
# Optional offline integration fixture. Feed it the official release archive
# and versioned GitHub SHA256SUMS file, not any real VM or user credentials.
set -euo pipefail
source="$(cd "$(dirname "$0")" && pwd)/bootstrap.sh"
archive="$(realpath "${1:?runtime tar.gz}")"
manifest="$(realpath "${2:?published SHA256SUMS.txt}")"
fixture="$(mktemp -d)"
trap 'rm -rf "$fixture"' EXIT
export fixture archive manifest source
mkdir -p "$fixture/bin" "$fixture/home/.local/share/accordcode-vm" "$fixture/prefix/share/qemu"
chmod 700 "$fixture/home/.local/share/accordcode-vm"
for file in disk.qcow2 seed.iso client known_hosts; do printf 'preserved %s\n' "$file" > "$fixture/home/.local/share/accordcode-vm/$file"; done
touch "$fixture/prefix/share/qemu/edk2-aarch64-code.fd"
cat > "$fixture/bin/uname" <<'EOF'
#!/bin/sh
echo aarch64
EOF
cat > "$fixture/bin/pkg" <<'EOF'
#!/bin/sh
echo "MOCK_PKG $*"
EOF
cat > "$fixture/bin/curl" <<'EOF'
#!/bin/bash
set -e
url="${@: -3:1}"
path="${@: -1}"
case "$url" in
 https://github.com/erskrayy/accordcode/releases/download/*/AccordCode-*-SHA256SUMS.txt) cp "$manifest" "$path";;
 https://github.com/erskrayy/accordcode/releases/download/*/"$(basename "$archive")") cp "$archive" "$path";;
 *) echo "Unexpected URL $url" >&2; exit 1;;
esac
EOF
cat > "$fixture/bin/qemu-system-aarch64" <<'EOF'
#!/bin/sh
echo "MOCK_QEMU" >> "$fixture/trace"
printf '%s\n' "$MOCK_VM_PID" > "$HOME/.local/share/accordcode-vm/qemu.pid"
EOF
cat > "$fixture/bin/scp" <<'EOF'
#!/bin/sh
echo "MOCK_SCP" >> "$fixture/trace"
EOF
cat > "$fixture/bin/ssh" <<'EOF'
#!/bin/bash
cmd="${!#}"
printf 'MOCK_SSH %s\n' "$cmd" >> "$fixture/trace"
case "$cmd" in
 "true") exit 0 ;;
 "python3 -c "*) exit 1 ;; # guest port unused
 "cloud-init status --wait"*) echo "MOCK_CLOUD_INIT_DONE" ;;
 "test -x "*) exit 0 ;;
 "if test -e "*)
   if [[ -f "$fixture/engine_installed" ]]; then echo "accordcode $MOCK_ENGINE_VERSION (contract 1)"
   else echo "ACCORD_ENGINE_MISSING"; fi ;;
 "/home/accord/.local/bin/.accordcode-new-"*" --version") echo "accordcode $MOCK_ENGINE_VERSION (contract 1)" ;;
 "mv -f /home/accord/.local/bin/.accordcode-new-"*) touch "$fixture/engine_installed" ;;
 "/usr/local/bin/accordcode-vm-serve default no")
   [[ -t 0 ]] || { echo "MOCK_SERVE_TTY_BAD"; exit 5; }
   echo "MOCK_SERVE_FOREGROUND_TTY_OK" ;;
 "mkdir -p "*) ;;
 "chmod 700 "*) ;;
 "rm -f "*) ;;
 *) echo "Unexpected guest command: $cmd" >&2; exit 1 ;;
esac
EOF
chmod +x "$fixture/bin/"*
cat > "$fixture/run.sh" <<'EOF'
#!/bin/bash
set -euo pipefail
export HOME="$fixture/home" PREFIX="$fixture/prefix" PATH="$fixture/bin:$PATH" MOCK_VM_PID=$$
MOCK_ENGINE_VERSION="$(basename "$archive")"
MOCK_ENGINE_VERSION="${MOCK_ENGINE_VERSION#AccordCode-Linux-ARM64-}"
MOCK_ENGINE_VERSION="${MOCK_ENGINE_VERSION%.tar.gz}"
export MOCK_ENGINE_VERSION
cat "$source" | bash -s -- --setup-and-start
cat "$source" | bash -s -- --setup-and-start
test "$(cat "$HOME/.local/share/accordcode-vm/disk.qcow2")" = "preserved disk.qcow2"
test "$(grep -c '^MOCK_QEMU$' "$fixture/trace")" = 1
test "$(grep -c '^MOCK_SCP$' "$fixture/trace")" = 1
test "$(grep -c '^MOCK_SSH /usr/local/bin/accordcode-vm-serve default no$' "$fixture/trace")" = 2
echo OFFICIAL_RELEASE_AUTO_SETUP_FIXTURE_OK
EOF
# pty.spawn provides controlling terminal even in a non-interactive CI host,
# proving stdout/stdin of guest serve are connected to a terminal.
python3 -c 'import pty,os,sys; sys.exit(os.waitstatus_to_exitcode(pty.spawn(["bash",sys.argv[1]])))' "$fixture/run.sh"
