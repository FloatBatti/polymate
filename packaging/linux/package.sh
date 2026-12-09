#!/usr/bin/env bash
# Builds dist/polymate-<version>-linux-<arch>.tar.gz containing
# polymate-<version>/{polymate,polymate-server,polymate.desktop,polymate.png}:
# the app and the server its agents run in, so they outlive it.
#
#   packaging/linux/package.sh x86_64-unknown-linux-gnu 0.1.0
#
# Set GENTLE_BIN=<path> to package an already-built binary instead of running
# `cargo build --profile dist --target <target-triple>` (the shipping profile),
# and POLYMATE_SERVER_BIN=<path> for the server.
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
  cargo build --profile dist --locked -p polymate --target "$target"
  binary="target/$target/dist/polymate"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }
if [[ -n "${POLYMATE_SERVER_BIN:-}" ]]; then
  server="$POLYMATE_SERVER_BIN"
else
  cargo build --profile dist --locked -p polymate-server --target "$target"
  server="target/$target/dist/polymate-server"
fi
[[ -x "$server" ]] || { echo "missing server: $server" >&2; exit 1; }

name="polymate-$version"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/polymate"
install -m 755 "$server" "$stage/polymate-server"
install -m 644 packaging/linux/polymate.desktop "$stage/polymate.desktop"
install -m 644 packaging/icons/icon-512.png "$stage/polymate.png"
# The poly kit, found next to the app (crates/app/src/features/kit/mod.rs),
# without its tests.
tar --exclude=kit/tests --exclude=kit/.github --exclude=kit/.gitignore -cf - kit | tar -C "$stage" -xf -

tarball="dist/$name-linux-$arch.tar.gz"
rm -f "$tarball"
tar -C dist -czf "$tarball" "$name"
echo "$tarball"
