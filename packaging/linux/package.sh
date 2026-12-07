#!/usr/bin/env bash
# Builds dist/batrix-ai-<version>-linux-<arch>.tar.gz containing
# batrix-ai-<version>/{batrix-ai,batrix-ai-server,batrix-ai.desktop,batrix-ai.png}:
# the app and the server its agents run in, so they outlive it.
#
#   packaging/linux/package.sh x86_64-unknown-linux-gnu 0.1.0
#
# Set GENTLE_BIN=<path> to package an already-built binary instead of running
# `cargo build --profile dist --target <target-triple>` (the shipping profile),
# and BATRIX_AI_SERVER_BIN=<path> for the server.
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
  cargo build --profile dist --locked -p batrix-ai --target "$target"
  binary="target/$target/dist/batrix-ai"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }
if [[ -n "${BATRIX_AI_SERVER_BIN:-}" ]]; then
  server="$BATRIX_AI_SERVER_BIN"
else
  cargo build --profile dist --locked -p batrix-ai-server --target "$target"
  server="target/$target/dist/batrix-ai-server"
fi
[[ -x "$server" ]] || { echo "missing server: $server" >&2; exit 1; }

name="batrix-ai-$version"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/batrix-ai"
install -m 755 "$server" "$stage/batrix-ai-server"
install -m 644 packaging/linux/batrix-ai.desktop "$stage/batrix-ai.desktop"
install -m 644 packaging/icons/icon-512.png "$stage/batrix-ai.png"
# The batrix kit, found next to the app (crates/app/src/features/kit/mod.rs),
# without its tests.
tar --exclude=kit/tests --exclude=kit/.github --exclude=kit/.gitignore -cf - kit | tar -C "$stage" -xf -

tarball="dist/$name-linux-$arch.tar.gz"
rm -f "$tarball"
tar -C dist -czf "$tarball" "$name"
echo "$tarball"
