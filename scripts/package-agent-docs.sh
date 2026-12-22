#!/bin/sh
# A single prompt attachment with the same public guides as the release.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target
for guide in llms.txt docs/AGENT_API.md docs/AGENT_SETUP.md docs/AGENT_OPS.md \
    docs/DECISIONS.md docs/QUICKSTART.md
do
    printf '<!-- %s -->\n\n' "$guide"
    cat "$guide"
    printf '\n'
done > target/llms-full.txt
