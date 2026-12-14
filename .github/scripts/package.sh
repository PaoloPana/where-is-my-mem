#!/usr/bin/env bash
# Package a release binary into a conventional archive and write its SHA-256.
#
# Usage: package.sh <version> <target> [out-dir]
#
# Expects the binary in target/<target>/release/ (cargo build --target <target>)
# and produces, in out-dir (default: dist):
#   where-is-my-mem-<version>-<target>.tar.gz   (Linux, macOS)
#   where-is-my-mem-<version>-<target>.zip      (Windows)
#   <archive>.sha256                            (sha256sum format)
# The archive holds one folder with the binary, README.md and LICENSE* if any.
set -euo pipefail

name=where-is-my-mem
version=${1:?version (e.g. v0.1.0) required}
target=${2:?target triple required}
out_dir=${3:-dist}

case "$target" in
  *windows*) exe="$name.exe"; ext=zip ;;
  *) exe="$name"; ext=tar.gz ;;
esac

bin="target/$target/release/$exe"
if [[ ! -f "$bin" ]]; then
  echo "error: $bin not found; build with: cargo build --locked --release --target $target" >&2
  exit 1
fi

stage="$name-$version-$target"
archive="$stage.$ext"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/$stage" "$out_dir"
cp "$bin" README.md "$work/$stage/"
shopt -s nullglob
for license in LICENSE* COPYING*; do
  cp "$license" "$work/$stage/"
done
shopt -u nullglob

out_abs=$(cd "$out_dir" && pwd)
rm -f "$out_abs/$archive" "$out_abs/$archive.sha256"
if [[ "$ext" == zip ]]; then
  if command -v 7z >/dev/null; then
    (cd "$work" && 7z a -tzip -bd "$out_abs/$archive" "$stage" >/dev/null)
  else
    (cd "$work" && zip -qr "$out_abs/$archive" "$stage")
  fi
else
  tar -C "$work" -czf "$out_abs/$archive" "$stage"
fi

# sha256sum on Linux and Git Bash on Windows, shasum on macOS.
if command -v sha256sum >/dev/null; then
  (cd "$out_abs" && sha256sum "$archive" > "$archive.sha256")
else
  (cd "$out_abs" && shasum -a 256 "$archive" > "$archive.sha256")
fi

echo "$out_dir/$archive"
cat "$out_abs/$archive.sha256"
