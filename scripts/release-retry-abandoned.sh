#!/usr/bin/env bash
#
# Decides whether a failed release run lost its build job to GitHub's macOS
# queue, and so deserves another attempt at that one job (LAC-10653).
#
# Reads the run's jobs (`gh api repos/<repo>/actions/runs/<id>/attempts/<n>/jobs`)
# on stdin. Prints one line, exits 0 unless the input is unusable:
#
#   retry <job id>      re-run that one job
#   skip <reason>       leave the run as it is
#
# Env: TARGET_JOB (job name, required), RUN_ATTEMPT (default 1),
#      MAX_ATTEMPTS (default 3).
#
# The caller only invokes this for a run whose conclusion is `failure`. A run a
# person cancels ends `cancelled`, so a deliberate stop is never retried. Here
# the job itself must also be `cancelled` with zero steps and no runner: a build
# that ran any step and failed (notarization, signing) is a real verdict and
# stays red. The budget is finite, after which the report job's issue stands.

set -euo pipefail

target="${TARGET_JOB:?TARGET_JOB is required}"
attempt="${RUN_ATTEMPT:-1}"
max="${MAX_ATTEMPTS:-3}"

jobs_json="$(cat)"
printf '%s' "$jobs_json" | jq -e '.jobs | type == "array"' >/dev/null ||
  { echo "::error::input is not a jobs listing" >&2; exit 1; }

pick() { # <jq field>
  printf '%s' "$jobs_json" | jq -r --arg n "$target" \
    '[.jobs[] | select(.name == $n)] | last | '"$1"' // empty'
}

id="$(pick .id)"
conclusion="$(pick .conclusion)"
steps="$(pick '(.steps | length)')"
runner="$(pick '(.runner_id // 0)')"

if [ -z "$id" ]; then echo "skip no job named '$target' in this run"; exit 0; fi
if [ "$conclusion" != "cancelled" ]; then echo "skip '$target' concluded '$conclusion'"; exit 0; fi
if [ "$steps" != "0" ]; then echo "skip '$target' ran $steps steps"; exit 0; fi
if [ "$runner" != "0" ]; then echo "skip '$target' had a runner"; exit 0; fi
if [ "$attempt" -ge "$max" ]; then echo "skip attempt $attempt of $max used"; exit 0; fi

echo "retry $id"
