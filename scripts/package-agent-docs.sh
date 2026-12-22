#!/bin/sh
# A single prompt attachment with the same public guides as the release.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target
while IFS= read -r guide
do
    case "$guide" in llms.txt|*.md) ;; *) continue ;; esac
    printf '<!-- %s -->\n\n' "$guide"
    cat "$guide"
    printf '\n'
done < scripts/agent-docs.txt > target/llms-full.txt
