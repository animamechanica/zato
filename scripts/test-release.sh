#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
name=zato-linux-x86_64
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
(cd target && sha256sum --check "$name.tar.gz.sha256")
tar -xzf "target/$name.tar.gz" -C "$tmp"
package="$tmp/$name"
(cd "$package" && sha256sum --check zato.sha256)
cmp LICENSE "$package/LICENSE"
cmp ui/fonts/manrope-OFL.txt "$package/manrope-OFL.txt"
cmp ui/fonts/nunito-OFL.txt "$package/nunito-OFL.txt"
while IFS= read -r file
do
    cmp "$file" "$package/$file"
done < scripts/agent-docs.txt
ZATO_TEST_BIN="$package/zato" .venv/bin/python tests/quickstart.py
