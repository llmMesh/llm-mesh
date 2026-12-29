#!/usr/bin/env bash
# Makes the Linux archive after a release build: tools/linux-archive.sh <version>
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
[ $# = 1 ] || { echo "usage: tools/linux-archive.sh <version>" >&2; exit 2; }
version=$1
name="llm-mesh-$version-linux-x64"
stage="target/$name"

[ -f target/release/llm_mesh ] || { echo "build target/release/llm_mesh first" >&2; exit 1; }

rm -rf "$stage"
mkdir -p "$stage"
cp target/release/llm_mesh "$stage/llm_mesh"
cp package/add-to-menu.sh "$stage/add-to-menu.sh"
cp package/llm-mesh.desktop "$stage/llm-mesh.desktop"
cp package/llm-mesh.png "$stage/llm-mesh.png"
python3 tools/licenses.py "$stage/licenses.txt" x86_64-unknown-linux-gnu

chmod 755 "$stage" "$stage/llm_mesh" "$stage/add-to-menu.sh"
chmod 644 "$stage/llm-mesh.desktop" "$stage/llm-mesh.png" "$stage/licenses.txt"
tar -C target --owner=0 --group=0 --numeric-owner -czf "$name.tar.gz" "$name"
sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"
