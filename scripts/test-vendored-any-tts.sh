#!/usr/bin/env bash
# Run the vendored any-tts tests, which `cargo test` at the root never reaches.
#
# vendor/any-tts is excluded from the workspace, so its #[cfg(test)] code is
# never built there. The CPU rewrites (Conv1d, ConvTranspose1d, AdaIN, LSTM)
# are numerical, and a candle or any-tts bump can break them without a compile
# error (LAC-9077, LAC-9110). The crate is copied, given an empty [workspace]
# table so cargo accepts it as its own root, and seeded with the root
# Cargo.lock so candle resolves to the version Juno ships. Its own target dir
# keeps this feature set (no metal) from evicting the app's build cache.
#
# Usage: scripts/test-vendored-any-tts.sh [extra cargo test args]
# Env:   WORK_DIR  scratch directory (default: a fresh mktemp -d)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="${WORK_DIR:-$(mktemp -d)}"
copy="$work/any-tts"

rm -rf "$copy"
mkdir -p "$work"
cp -R "$root/vendor/any-tts" "$copy"
cp "$root/Cargo.lock" "$copy/Cargo.lock"
printf '\n[workspace]\n' >> "$copy/Cargo.toml"

CARGO_TARGET_DIR="$work/any-tts-target" \
  cargo test --release --manifest-path "$copy/Cargo.toml" --lib \
  --no-default-features --features kokoro,vibevoice,voxtral,download "$@" -- layers:: zip_names::
