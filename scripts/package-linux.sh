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
install -m 644 LICENSE "$out/LICENSE"
install -m 755 target/release/zato "$out/zato"
install -m 644 docs/QUICKSTART.md "$out/QUICKSTART.md"
(cd "$out" && sha256sum zato > zato.sha256 && sha256sum -c zato.sha256)
# Use an explicit allowlist even when reusing an existing output directory.
set -- "$name/LICENSE" "$name/zato" "$name/zato.sha256" "$name/QUICKSTART.md" "$name/llms-full.txt"
for license in manrope-OFL.txt nunito-OFL.txt
do
    install -m 644 "ui/fonts/$license" "$out/$license"
    set -- "$@" "$name/$license"
done
while IFS= read -r file
do
    install -m 644 "$file" "$out/$file"
    set -- "$@" "$name/$file"
done < scripts/agent-docs.txt
tar -C target -czf "$out.tar.gz" "$@"
(cd target && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
