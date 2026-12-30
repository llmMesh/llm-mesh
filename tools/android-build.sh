#!/usr/bin/env bash
# Builds mesh-probe for an Android phone (arm64, API 24) and prints the path of the binary.
# Needs ANDROID_NDK_HOME and the Rust target aarch64-linux-android.
# Arguments go to cargo, for example: tools/android-build.sh --release
set -euo pipefail

: "${ANDROID_NDK_HOME:?set it to the folder of the Android NDK}"

case "$(uname -s)" in
    MINGW* | MSYS*)
        ndk="$(cygpath -m "$ANDROID_NDK_HOME")"
        host=windows-x86_64 script=.cmd exe=.exe
        ;;
    Linux) ndk="$ANDROID_NDK_HOME" host=linux-x86_64 script="" exe="" ;;
    *) echo "no NDK folder known for $(uname -s)" >&2; exit 1 ;;
esac

bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
clang="$bin/aarch64-linux-android24-clang$script"
ar="$bin/llvm-ar$exe"
for tool in "$clang" "$ar"; do
    [ -f "$tool" ] || { echo "not found: $tool" >&2; exit 1; }
done

export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang"
export CC_aarch64_linux_android="$clang"
export AR_aarch64_linux_android="$ar"

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Cargo names the binary itself in its JSON messages, whatever profile was asked for.
# Compiler errors and warnings still go to the terminal.
binary="$(cargo build -p mesh-probe --target aarch64-linux-android \
    --message-format=json-render-diagnostics "$@" |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1 | tr -s '\\' '/')"
[ -f "$binary" ] || { echo "cargo named no binary" >&2; exit 1; }
echo "$binary"
