#!/usr/bin/env bash
#
# Behaviour tests for scripts/release-retry-abandoned.sh (LAC-10653).
# Pure: the jobs listing is a fixture on stdin.

# shellcheck disable=SC2016,SC2034

set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../release-retry-abandoned.sh"
pass=0
fail=0

# mk_jobs <build conclusion> <build steps json> <build runner_id>
mk_jobs() {
  printf '{"jobs":[
    {"id":1,"name":"gate","conclusion":"success","steps":[{}],"runner_id":9},
    {"id":2,"name":"build","conclusion":"%s","steps":%s,"runner_id":%s},
    {"id":3,"name":"homebrew","conclusion":"skipped","steps":[],"runner_id":0}
  ]}' "$1" "$2" "$3"
}

check() { # <name> <expected> <env assignments> <jobs json>
  local name="$1" want="$2" got
  # shellcheck disable=SC2086
  got="$(printf '%s' "$4" | env -u MAX_ATTEMPTS -u RUN_ATTEMPT TARGET_JOB=build $3 "$script")"
  case "$got" in
    "$want"|"$want "*) pass=$((pass + 1)); echo "ok   $name" ;;
    *) fail=$((fail + 1)); echo "FAIL $name: wanted '$want' got '$got'" ;;
  esac
}

check "abandoned: retries that job" "retry 2" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[]' 0)"
check "abandoned on attempt 2 retries" "retry 2" "RUN_ATTEMPT=2" "$(mk_jobs cancelled '[]' 0)"
check "attempts exhausted: no retry" "skip" "RUN_ATTEMPT=3" "$(mk_jobs cancelled '[]' 0)"
check "real failure: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs failure '[{}]' 5)"
check "cancelled after steps ran: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[{}]' 5)"
check "cancelled with a runner: no retry" "skip" "RUN_ATTEMPT=1" "$(mk_jobs cancelled '[]' 5)"
check "target job absent: no retry" "skip" "TARGET_JOB=build-tauri" "$(mk_jobs cancelled '[]' 0)"

if printf 'nope' | TARGET_JOB=build "$script" >/dev/null 2>&1; then
  fail=$((fail + 1)); echo "FAIL garbage input must fail loudly"
else
  pass=$((pass + 1)); echo "ok   garbage input fails loudly"
fi

echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
