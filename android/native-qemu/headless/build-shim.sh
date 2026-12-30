#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:?output required}
arm=${ACCORD_SHIM_CC_ARM64:-aarch64-linux-gnu-gcc}
x86=${ACCORD_SHIM_CC_X86_64:-gcc}
flags=(-O2 -fPIC -fno-stack-protector -fno-builtin -fvisibility=hidden -nostdlib -shared -Wl,-soname,libjack.so.0.so -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384 -Wl,--no-undefined)
for abi in arm64-v8a x86_64; do
  cc=$arm; [ "$abi" != x86_64 ] || cc=$x86
  mkdir -p "$out/lib/$abi"
  tmp="$out/lib/$abi/libjack.so.0.so.new"
  "$cc" "${flags[@]}" -o "$tmp" "$here/accord-jack-disabled.c"
  mv -f "$tmp" "$out/lib/$abi/libjack.so.0.so"
done
python3 "$here/prune.py" "$out" "$here" "$arm" "$x86"
