#!/usr/bin/env bash
# Makes README.md's relative links absolute, for the PyPI project page: nothing there resolves them.
# CI runs it before each build; the repository keeps the relative ones, which work in a fork too.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

grep -oE '\]\([^)#]+|src="[^"]+' README.md | sed -E 's/^(\]\(|src=")//' | grep -v '^https:' | while read -r file; do
	[ -f "$file" ] || { echo "error: README.md links to $file, which does not exist" >&2; exit 1; }
done
sed -i.bak -E \
	-e 's#src="(assets/)#src="https://raw.githubusercontent.com/golyshevskii/tooweak/main/\1#' \
	-e 's#\]\(([^:)]+)\)#](https://github.com/golyshevskii/tooweak/blob/main/\1)#g' README.md
rm README.md.bak
if grep -nE '\]\([^h]|(src|href)="[^h]' README.md; then
	echo "error: relative links are left in README.md" >&2
	exit 1
fi
