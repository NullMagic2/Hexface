#!/bin/sh
# Build and publish the full per-user command set, without changing the running session.
set -eu
cd "$(dirname "$0")"
exec /usr/bin/python3 -B tools/build_bundle.py "$@"
