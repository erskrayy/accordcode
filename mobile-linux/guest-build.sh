#!/bin/bash
set -euo pipefail
umask 077
[[ "$(id -u)" != 0 && "$(uname -m)" == aarch64 ]] || exit 1
ref="${1:-main}"
[[ "$ref" == main || "$ref" =~ ^[0-9a-f]{40}$ ]] || exit 2
sudo apt-get update
sudo apt-get install -y --no-install-recommends build-essential pkg-config cmake git curl ca-certificates
if [[ ! -x "$HOME/.cargo/bin/rustup" ]]; then
  temp="$(mktemp -d)"
  trap 'rm -rf -- "$temp"' EXIT
  cd "$temp"
  url=https://static.rust-lang.org/rustup/dist/aarch64-unknown-linux-gnu/rustup-init
  curl -fL --proto '=https' "$url" -o rustup-init
  curl -fL --proto '=https' "$url.sha256" -o rustup-init.sha256
  expected="$(head -c 64 rustup-init.sha256)"
  [[ "$expected" =~ ^[0-9a-f]{64}$ ]]
  printf '%s  rustup-init\n' "$expected" | sha256sum -c -
  chmod 700 rustup-init
  ./rustup-init -y --profile minimal --default-toolchain none --no-modify-path
fi
export PATH="$HOME/.cargo/bin:$PATH"
work="$(mktemp -d "$HOME/accordcode-build.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
git -C "$work" init -q
git -C "$work" -c protocol.file.allow=never -c http.sslVerify=true fetch --depth=1 https://github.com/erskrayy/accordcode.git "$ref"
git -C "$work" checkout -q --detach FETCH_HEAD
(cd "$work" && cargo build --release --locked --bin accordcode)
mkdir -p "$HOME/.local/bin"
new="$(mktemp "$HOME/.local/bin/.accordcode.XXXXXX")"
install -m755 "$work/target/release/accordcode" "$new"
"$new" --version | grep -Ei '^accordcode [0-9]+\.[0-9]+\.[0-9]+'
mv -f -- "$new" "$HOME/.local/bin/accordcode"
