#!/bin/sh
# Package the release with no credentials, deployment state or fixture reports.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -sm)" = "Linux x86_64"
name=zato-linux-x86_64
out=target/$name
mkdir -p "$out/docs/ZATO/examples/api"
sh scripts/package-agent-docs.sh
install -m 644 target/llms-full.txt "$out/llms-full.txt"
install -m 755 target/release/zato "$out/zato"
install -m 644 docs/QUICKSTART.md "$out/QUICKSTART.md"
(cd "$out" && sha256sum zato > zato.sha256 && sha256sum -c zato.sha256)
# Use an explicit allowlist even when reusing an existing output directory.
set -- "$name/zato" "$name/zato.sha256" "$name/QUICKSTART.md" "$name/llms-full.txt"
for file in llms.txt docs/QUICKSTART.md docs/AGENT_API.md docs/AGENT_SETUP.md \
    docs/AGENT_OPS.md docs/DECISIONS.md docs/ZATO/examples/api/openapi.yaml \
    docs/ZATO/examples/api/admin.openapi.yaml \
    docs/ZATO/examples/api/catalog-response.json
do
    install -m 644 "$file" "$out/$file"
    set -- "$@" "$name/$file"
done
tar -C target -czf "$out.tar.gz" "$@"
(cd target && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
