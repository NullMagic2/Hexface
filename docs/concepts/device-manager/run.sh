#!/bin/sh
# Build and run the Hexface sample against the installed HexTk SDK.
set -eu
cd "$(dirname "$0")"
sdk=${HEXTK_SDK:-/usr/lib/x86_64-linux-gnu/hextk}
build=$(mktemp -d)
trap 'rm -f "$build/device-manager"; rmdir "$build"' EXIT
rustc --edition=2024 -L "dependency=$sdk/deps" --extern "hextk=$sdk/libhex_toolkit.rlib" device_manager.rs -o "$build/device-manager"
"$build/device-manager"
