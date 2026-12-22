#!/bin/sh
# Package the release with no credentials, deployment state or fixture reports.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -sm)" = "Linux x86_64"
out=target/zato-linux-x86_64
mkdir -p "$out"
install -m 755 target/release/zato "$out/zato"
install -m 644 docs/QUICKSTART.md "$out/QUICKSTART.md"
(cd "$out" && sha256sum zato > zato.sha256 && sha256sum -c zato.sha256)
tar -C target -czf "$out.tar.gz" zato-linux-x86_64/zato \
    zato-linux-x86_64/zato.sha256 zato-linux-x86_64/QUICKSTART.md
(cd target && sha256sum zato-linux-x86_64.tar.gz > zato-linux-x86_64.tar.gz.sha256)
