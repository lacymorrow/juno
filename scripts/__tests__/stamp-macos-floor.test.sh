#!/usr/bin/env bash
#
# Behaviour tests for scripts/stamp-macos-floor.sh.
#
# `gh` and PlistBuddy are stubbed, so nothing here talks to GitHub and the suite
# runs on Linux. What matters is that a release either ends with the floor in
# latest.json or goes red: the canary step copies whatever the release holds,
# and an app reads a manifest with no floor as "any Mac can open this".

# check() evals its condition, so the single quotes are deliberate and the
# variables used inside them look unused.
# shellcheck disable=SC2016,SC2034

set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../stamp-macos-floor.sh"

pass=0
fail=0

setup() {
  work="$(mktemp -d)"
  state="$work/state"
  bin="$work/bin"
  mkdir -p "$state" "$bin"
  : >"$state/calls"
  : >"$work/Info.plist"
  printf '{"version":"0.9.0","platforms":{"darwin-aarch64":{"signature":"sig","url":"u"}}}' >"$state/latest.json"

  cat >"$bin/gh" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "gh $*" >>"$STATE/calls"
case "$2" in
  view)
    [ "${STUB_VIEW:-ok}" = fail ] && exit 1
    if [ "${STUB_ASSET:-present}" = present ]; then printf 'Juno.dmg\nlatest.json\n'; else echo Juno.dmg; fi ;;
  download)
    [ "${STUB_DOWNLOAD:-ok}" = fail ] && exit 1
    while [ $# -gt 0 ]; do [ "$1" = --dir ] && dir="$2"; shift; done
    mkdir -p "$dir" && cp "$STATE/latest.json" "$dir/latest.json" ;;
  upload)
    echo x >>"$STATE/uploads"
    [ "$(wc -l <"$STATE/uploads")" -le "${STUB_UPLOAD_FAILURES:-0}" ] && exit 1
    cp "$4" "$STATE/uploaded.json" ;;
esac
STUB
  cat >"$bin/plistbuddy" <<'STUB'
#!/usr/bin/env bash
[ -n "${STUB_FLOOR-14.0}" ] || exit 1
printf '%s\n' "${STUB_FLOOR-14.0}"
STUB
  chmod +x "$bin/gh" "$bin/plistbuddy"
}

run() {
  (cd "$work" && env STATE="$state" PATH="$bin:$PATH" PLISTBUDDY="$bin/plistbuddy" \
    REPO=o/r TAG=v0.9.0 RETRY_SLEEP=0 "$@" "$script" "$work/Info.plist") >"$work/out" 2>&1
  status=$?
}

check() {
  if eval "$2"; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    echo "FAIL: $1"
    sed 's/^/    /' "$work/out"
  fi
}

setup; run
check "stamps the floor" '[ "$status" = 0 ] && [ "$(jq -r .macosMinimumSystemVersion "$state/uploaded.json")" = 14.0 ]'
check "keeps the rest of the manifest" '[ "$(jq -r ".platforms[\"darwin-aarch64\"].signature + .version" "$state/uploaded.json")" = sig0.9.0 ]'

setup; run STUB_ASSET=absent
check "no manifest is nothing to stamp" '[ "$status" = 0 ] && [ ! -e "$state/uploaded.json" ]'

setup; run STUB_VIEW=fail
check "an unreadable release fails" '[ "$status" != 0 ]'

setup; run STUB_DOWNLOAD=fail
check "a failed download of a listed manifest fails" '[ "$status" != 0 ] && [ ! -e "$state/uploaded.json" ]'

setup; run STUB_FLOOR=
check "a plist with no floor fails" '[ "$status" != 0 ] && [ ! -e "$state/uploaded.json" ]'
check "and says why" 'grep -q "::error::could not read LSMinimumSystemVersion" "$work/out"'

setup; run STUB_FLOOR=sonoma
check "a floor the app could not read fails" '[ "$status" != 0 ] && [ ! -e "$state/uploaded.json" ]'

setup; run STUB_UPLOAD_FAILURES=2
check "retries a failed upload" '[ "$status" = 0 ] && [ -e "$state/uploaded.json" ]'

setup; run STUB_UPLOAD_FAILURES=9
check "an upload that never lands fails" '[ "$status" != 0 ]'

# The field name is a contract between this script and the updater.
key="$(sed -n 's/^const FEED_MACOS_FLOOR_KEY: &str = "\(.*\)";$/\1/p' "$here/../../src-tauri/src/updater.rs")"
setup; run
check "writes the field the updater reads" '[ -n "$key" ] && [ "$(jq -r --arg k "$key" ".[\$k]" "$state/uploaded.json")" = 14.0 ]'

echo "$pass passed, $fail failed"
[ "$fail" = 0 ]
