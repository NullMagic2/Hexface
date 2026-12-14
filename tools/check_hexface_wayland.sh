#!/usr/bin/env bash
# Only run the input fixture inside the isolated headless compositor.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/system}"
exe=$(cargo test --offline --locked --manifest-path hexface-wayland/Cargo.toml --test native --no-run --message-format=json-render-diagnostics |
python3 -c 'import json,sys
paths=[r["executable"] for r in map(json.loads,sys.stdin) if r.get("target",{}).get("name")=="native" and r.get("executable")]
if len(paths)!=1: sys.exit("Expected one Wayland integration test executable")
print(paths[0])')
sway=${1:-$(command -v sway)}
grim=${2:-$(dirname "$sway")/grim}
if [[ ! -x "$grim" ]]; then grim=$(command -v grim); fi
timeout 35 python3 -B tools/run_wayland_fixture.py --sway "$sway" --grim "$grim" -- "$exe" --ignored --nocapture
