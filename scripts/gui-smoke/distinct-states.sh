#!/bin/bash
# usage: distinct-states.sh <dir> <state> <state> [<state>...]
# Fails if any two <dir>/<state>.png are byte-identical (LAC-9826: a state that
# captured another state's window passes the per-image check). Fails closed: a
# missing file or a short hash list is an error, never a pass.
set -euo pipefail
DIR=$1; shift
[ "$#" -ge 2 ] || { echo "FAIL: need at least two states to compare"; exit 1; }
cd "$DIR"
files=(); for s in "$@"; do files+=("$s.png"); done
sums=$(shasum -a 256 "${files[@]}")
n=$(printf '%s\n' "$sums" | grep -c .)
[ "$n" -eq "${#files[@]}" ] || { echo "FAIL: hashed $n of ${#files[@]} images"; exit 1; }
# Print every member of every duplicate group, not just the second of each pair.
dups=$(printf '%s\n' "$sums" | sort | awk '{c[$1]++; f[$1]=f[$1] " " $2} END{for(h in c) if(c[h]>1) print f[h]}')
if [ -n "$dups" ]; then
  echo "FAIL: identical pixels captured for different states:$(printf '%s' "$dups" | tr '\n' ';')"; exit 1
fi
echo "all ${#files[@]} states captured distinct images"
