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

# mk_jobs <macos conclusion> <macos steps json> <macos runner_id> <gate conclusion>
mk_jobs() {
  printf '{"jobs":[
    {"id":1,"name":"Detect Rust-relevant changes","conclusion":"success","steps":[{}],"runner_id":9},
    {"id":2,"name":"Rust (macOS fmt + clippy + test)","conclusion":"%s","steps":%s,"runner_id":%s},
    {"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"%s","steps":[{}],"runner_id":9}
  ]}' "$1" "$2" "$3" "$4"
}

check() { # <name> <expected output> <env assignments> <jobs json>
  local name="$1" want="$2" got
  # shellcheck disable=SC2086  # $3 is several VAR=value words on purpose
  got="$(printf '%s' "$4" | env -u MAX_ATTEMPTS -u RUN_ATTEMPT $3 "$script")"
  # A bare verdict word ("skip") also matches "skip <reason>".
  case "$got" in
    "$want"|"$want "*) pass=$((pass + 1)); echo "ok   $name" ;;
    *) fail=$((fail + 1)); echo "FAIL $name: wanted '$want' got '$got'" ;;
  esac
}

check "abandoned: retries that one job" "retry 2" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[]' 0 failure)"
check "abandoned on attempt 2 still retries" "retry 2" "RUN_ATTEMPT=2" "$(mk_jobs cancelled '[]' 0 failure)"
check "attempts exhausted: stays red" "skip" "RUN_ATTEMPT=3" "$(mk_jobs cancelled '[]' 0 failure)"
check "genuine failure: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs failure '[{},{}]' 7 failure)"
check "failure with zero steps: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs failure '[]' 0 failure)"
check "supersede cancel (gate cancelled too): no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[]' 0 cancelled)"
check "cancelled mid-run (steps ran): no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[{}]' 7 failure)"
check "success: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs success '[{}]' 7 success)"
check "no macOS job (Rust not needed): no retry" "skip" "RUN_ATTEMPT=1" '{"jobs":[{"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"success","steps":[{}],"runner_id":9}]}'

check "cancelled, zero steps, but it had a runner: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[]' 5 failure)"
check "MAX_ATTEMPTS=5 allows attempt 3" "retry 2" "RUN_ATTEMPT=3 MAX_ATTEMPTS=5" "$(mk_jobs cancelled '[]' 0 failure)"
check "MAX_ATTEMPTS=5 stops at attempt 5" "skip" "RUN_ATTEMPT=5 MAX_ATTEMPTS=5" "$(mk_jobs cancelled '[]' 0 failure)"
# Two jobs with the same name (a re-run attempt listing): the last one decides.
check "duplicate names: last one wins (retry its id)" "retry 4" "RUN_ATTEMPT=1" '{"jobs":[
  {"id":2,"name":"Rust (macOS fmt + clippy + test)","conclusion":"success","steps":[{}],"runner_id":7},
  {"id":4,"name":"Rust (macOS fmt + clippy + test)","conclusion":"cancelled","steps":[],"runner_id":0},
  {"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"failure","steps":[{}],"runner_id":9}]}'
check "duplicate names: last one succeeded, no retry" "skip" "RUN_ATTEMPT=1" '{"jobs":[
  {"id":2,"name":"Rust (macOS fmt + clippy + test)","conclusion":"cancelled","steps":[],"runner_id":0},
  {"id":4,"name":"Rust (macOS fmt + clippy + test)","conclusion":"success","steps":[{}],"runner_id":7},
  {"id":3,"name":"Rust (fmt + clippy + test)","conclusion":"failure","steps":[{}],"runner_id":9}]}'

# A parse miss must be loud, not a quiet "nothing to retry".
if printf 'not json' | "$script" >/dev/null 2>&1; then
  fail=$((fail + 1)); echo "FAIL garbage input exited 0"
else
  pass=$((pass + 1)); echo "ok   garbage input fails loudly"
fi

echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
