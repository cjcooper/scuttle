#!/usr/bin/env bash
# Syntax-check the UI's scripts the way each page loads them. Classic
# <script> tags share one global scope, so a top-level name declared in two
# files stops the second file from loading; `node --check` on each file alone
# misses that. Usage: tools/check-ui.sh
set -euo pipefail
cd "$(dirname "$0")/../ui"
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT
status=0
for page in *.html; do
  out="$tmp/${page%.html}.js"
  : >"$out"
  for src in $(grep -o '<script src="[^"]*"' "$page" | sed 's/.*src="\(.*\)"/\1/' | grep -v '^vendor/'); do
    cat "$src" >>"$out"
    printf '\n' >>"$out"
  done
  if node --check "$out" 2>"$tmp/err"; then
    echo "ok   $page"
  else
    echo "FAIL $page"
    sed -n '1,5p' "$tmp/err"
    status=1
  fi
done
exit $status
