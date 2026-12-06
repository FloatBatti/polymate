#!/usr/bin/env bash
# Builds dist/float-ai-ui-<version>-linux-<arch>.tar.gz containing
# float-ai-ui-<version>/{float-ai-ui,float-ai-ui.desktop,float-ai-ui.png}.
#
#   packaging/linux/package.sh x86_64-unknown-linux-gnu 0.1.0
#
# Set GENTLE_BIN=<path> to package an already-built binary instead of running
# `cargo build --profile dist --target <target-triple>` (the shipping profile).
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <target-triple> <version>" >&2
  exit 2
fi
target="$1"
version="$2"
case "$target" in
  x86_64-unknown-linux-gnu) arch=x86_64 ;;
  aarch64-unknown-linux-gnu) arch=aarch64 ;;
  *) echo "unsupported Linux target: $target" >&2; exit 2 ;;
esac

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

if [[ -n "${GENTLE_BIN:-}" ]]; then
  binary="$GENTLE_BIN"
else
  cargo build --profile dist --locked -p float-ai-ui --target "$target"
  binary="target/$target/dist/float-ai-ui"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }

name="float-ai-ui-$version"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/float-ai-ui"
install -m 644 packaging/linux/float-ai-ui.desktop "$stage/float-ai-ui.desktop"
install -m 644 packaging/icons/icon-512.png "$stage/float-ai-ui.png"

tarball="dist/$name-linux-$arch.tar.gz"
rm -f "$tarball"
tar -C dist -czf "$tarball" "$name"
echo "$tarball"
