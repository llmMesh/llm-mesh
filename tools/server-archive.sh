#!/usr/bin/env bash
# Makes the server's Linux archive after a release build: tools/server-archive.sh <version>
# <version> is the version in the release tag, with its leading v, as in v0.3.0, so that the
# archive and its folder hold the names that the updater asks for:
# llm-mesh-server-v0.3.0-linux-x64.tar.gz and llm-mesh-server-v0.3.0-linux-x64/.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
[ $# = 1 ] || { echo "usage: tools/server-archive.sh <version>" >&2; exit 2; }
version=$1
case "$version" in
  v?*) ;;
  *) echo "the version is the one in the tag, with the leading v, as in v0.3.0" >&2; exit 2 ;;
esac
name="llm-mesh-server-$version-linux-x64"
stage="target/$name"

[ -f target/release/llm-mesh-server ] || { echo "build target/release/llm-mesh-server first" >&2; exit 1; }

if ! needed=$(readelf -d target/release/llm-mesh-server | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); then
  echo "cannot read the dynamic libraries of target/release/llm-mesh-server with readelf" >&2
  exit 1
fi
for library in $needed; do
  case "$library" in
    libc.so.6|libm.so.6|libgcc_s.so.1|ld-linux-x86-64.so.2) ;;
    *)
      echo "llm-mesh-server needs $library, which is not allowed" >&2
      exit 1
      ;;
  esac
done

rm -rf "$stage"
mkdir -p "$stage"
cp target/release/llm-mesh-server "$stage/llm-mesh-server"
cp package/llm-mesh-server.service "$stage/llm-mesh-server.service"
python3 tools/licenses.py --no-default-features "$stage/licenses.txt" x86_64-unknown-linux-gnu

chmod 755 "$stage" "$stage/llm-mesh-server"
chmod 644 "$stage/llm-mesh-server.service" "$stage/licenses.txt"
tar -C target --owner=0 --group=0 --numeric-owner -czf "$name.tar.gz" "$name"
sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"
