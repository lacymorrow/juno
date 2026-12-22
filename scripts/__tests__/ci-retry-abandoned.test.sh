#!/usr/bin/env bash
#
# Behaviour tests for scripts/ci-retry-abandoned.sh (LAC-10653).
#
# Pure: the jobs listing is a fixture on stdin, so nothing talks to GitHub.
# The fixtures mirror what the Actions API returned for PR #1294 and #1296:
# an abandoned job is `cancelled`, has `steps: []` and `runner_id: 0`.

# shellcheck disable=SC2016,SC2034

set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../ci-retry-abandoned.sh"

pass=0
fail=0

# jobs <macos conclusion> <macos steps json> <macos runner_id> <gate conclusion>
jobs() {
  printf '{"jobs":[
    {"id":1,"name":"Detect Rust-relevant changes","conclusion":"success","steps":[{}],"runner_id":9},
    {"id":2,"name":"Rust (macOS fmt + clippy + test)","conclusion":"%s","steps":%s,"runner_id":%s},
    {"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"%s","steps":[{}],"runner_id":9}
  ]}' "$1" "$2" "$3" "$4"
}

check() { # <name> <expected output> <env assignments> <jobs json>
  local name="$1" want="$2" got
  got="$(printf '%s' "$4" | env "$3" "$script")"
  if [ "$got" = "$want" ] || { [ "${want%% *}" = "${want}" ] && [ "${got%% *}" = "$want" ]; }; then
    pass=$((pass + 1)); echo "ok   $name"
  else
    fail=$((fail + 1)); echo "FAIL $name: wanted '$want' got '$got'"
  fi
}

check "abandoned: retries that one job" "retry 2" "RUN_ATTEMPT=1" "$(jobs cancelled '[]' 0 failure)"
check "abandoned on attempt 2 still retries" "retry 2" "RUN_ATTEMPT=2" "$(jobs cancelled '[]' 0 failure)"
check "attempts exhausted: stays red" "skip" "RUN_ATTEMPT=3" "$(jobs cancelled '[]' 0 failure)"
check "genuine failure: no retry" "skip" "RUN_ATTEMPT=1" "$(jobs failure '[{},{}]' 7 failure)"
check "failure with zero steps: no retry" "skip" "RUN_ATTEMPT=1" "$(jobs failure '[]' 0 failure)"
check "supersede cancel (gate cancelled too): no retry" "skip" "RUN_ATTEMPT=1" "$(jobs cancelled '[]' 0 cancelled)"
check "cancelled mid-run (steps ran): no retry" "skip" "RUN_ATTEMPT=1" "$(jobs cancelled '[{}]' 7 failure)"
check "success: no retry" "skip" "RUN_ATTEMPT=1" "$(jobs success '[{}]' 7 success)"
check "no macOS job (Rust not needed): no retry" "skip" "RUN_ATTEMPT=1" '{"jobs":[{"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"success","steps":[{}],"runner_id":9}]}'

# A parse miss must be loud, not a quiet "nothing to retry".
if printf 'not json' | "$script" >/dev/null 2>&1; then
  fail=$((fail + 1)); echo "FAIL garbage input exited 0"
else
  pass=$((pass + 1)); echo "ok   garbage input fails loudly"
fi

echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
