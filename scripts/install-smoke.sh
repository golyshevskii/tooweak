#!/usr/bin/env bash
# Installs a wheel or an sdist into a new environment and runs its `tooweak` on a small project.
# Usage: scripts/install-smoke.sh <wheel or sdist>
set -euo pipefail

archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cp -R "$root/tests/fixtures/shop" "$work/shop"
python3 -m venv "$work/venv"
"$work/venv/bin/python" -m pip install --quiet --disable-pip-version-check pytest "$archive"
cd "$work/shop"
export PATH="$work/venv/bin:$PATH"

[ "$(command -v tooweak)" = "$work/venv/bin/tooweak" ]
[ "$(tooweak --version)" = "tooweak $version" ]
code=0
output="$(tooweak check src/shop/config.py)" || code=$?
echo "$output"
[ "$code" -eq 1 ]
grep -q '^src/shop/config.py:5: mutation not noticed by the tests$' <<<"$output"
grep -q '^  + TWK004 return DEFAULT_CURRENCY$' <<<"$output"
echo "OK: $(basename "$archive") installs and runs"
