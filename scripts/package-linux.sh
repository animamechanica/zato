#!/bin/sh
# Keep the standalone Linux smoke test independent of the optional Go toolchain.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -sm)" = "Linux x86_64"
exec .venv/bin/python scripts/package-release.py linux-x86_64 --gateway-only
