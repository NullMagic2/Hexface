#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cfg=$(mktemp -d)
trap 'rmdir "$cfg" 2>/dev/null || true' EXIT
XDG_CONFIG_HOME="$cfg" GSETTINGS_BACKEND=memory HEXFACE_TEST_ATSPI=1 \
    dbus-run-session -- xvfb-run -a cargo test --locked --offline -p hexface-core --test ui live_controls -- --exact --nocapture
