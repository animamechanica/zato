#!/bin/sh
# Run inside the selected remote MusicGen directory before starting the service.
set -eu
umask 077
test "$PWD" = "${ZATO_MUSIC_HOME:?Set ZATO_MUSIC_HOME to this directory}"
test ! -f installed
export PATH="$HOME/.local/bin:$PATH"
export UV_CACHE_DIR="$PWD/cache"
mkdir -p weights
rev=4c8334b02c6ec4e8664a91979669a501ec497792
url="https://huggingface.co/facebook/musicgen-small/resolve/$rev"
if [ ! -x venv/bin/python ]; then
    uv venv --python /usr/bin/python3 venv
fi
uv pip install --python venv/bin/python --only-binary :all: \
    "https://download.pytorch.org/whl/cpu/torch-2.8.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl" \
    -r requirements.txt
uv pip check --python venv/bin/python
while read -r sha name; do
    file="weights/$name"
    if [ -f "$file" ] && printf '%s  %s\n' "$sha" "$file" |
        sha256sum --check --status; then
        continue
    fi
    curl -fsSL --proto '=https' --retry 2 -o "$file.part" "$url/$name"
    printf '%s  %s\n' "$sha" "$file.part" | sha256sum -c -
    mv "$file.part" "$file"
done < weights.sha256
(cd weights && sha256sum -c ../weights.sha256)
printf '#!/bin/sh\nexec "%s/venv/bin/python" -IB "%s/generate.py" "%s/weights"\n' \
    "$PWD" "$PWD" "$PWD" > runner
chmod 700 runner
touch installed
