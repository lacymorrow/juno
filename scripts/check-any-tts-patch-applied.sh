#!/usr/bin/env bash
# Fail when Cargo.lock resolves any-tts from the registry instead of the
# vendored copy (LAC-9110).
#
# The root [patch.crates-io] swaps in vendor/any-tts only while its version
# satisfies every `any-tts` requirement. When it stops doing so (a requirement
# bumped past the vendored version, a `cargo update` to a newer release) cargo
# prints a warning, drops the patch and ships stock any-tts, which is about
# twice as slow on an Intel Mac. A path dependency has no `source` line in
# Cargo.lock; a registry one does.
set -euo pipefail

lock="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/Cargo.lock}"

block="$(awk '
  /^\[\[package\]\]/ { if (found) exit; inpkg = 1; buf = ""; next }
  inpkg { buf = buf $0 "\n" }
  inpkg && $0 == "name = \"any-tts\"" { found = 1 }
  END { if (found) printf "%s", buf }
' "$lock")"

if [ -z "$block" ]; then
  echo "any-tts is not in $lock: the vendored copy is unused or the lockfile is stale" >&2
  exit 1
fi
if grep -q '^source = ' <<<"$block"; then
  echo "any-tts in $lock comes from a registry, so vendor/any-tts is NOT applied:" >&2
  echo "$block" | head -3 | sed 's/^/  /' >&2
  echo "Check the [patch.crates-io] entry in Cargo.toml and the =0.1.3 pin in src-tauri/Cargo.toml." >&2
  exit 1
fi
echo "any-tts resolves to the vendored copy ($(grep '^version' <<<"$block"))"
