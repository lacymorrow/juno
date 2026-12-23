#!/usr/bin/env bash
#
# Decides whether a finished CI run lost its macOS job to GitHub's queue, and
# so deserves exactly one more attempt at that job (LAC-10653).
#
# Reads the run's jobs (`gh api repos/<repo>/actions/runs/<id>/jobs`) on stdin.
# Prints one line and always exits 0 unless the input is unusable:
#
#   retry <job id>      re-run that one job
#   skip <reason>       leave the run as it is
#
# Every clause below exists so that red stays red:
#
#   - `cancelled` + zero steps + no runner is the abandonment. A job that ran
#     any step and then failed is a real verdict, never retried.
#   - The aggregator `Rust (fmt + clippy + test)` must have RUN and FAILED. When
#     a newer push supersedes a run (`cancel-in-progress`) GitHub cancels every
#     job, `always()` ones included, so the aggregator ends `cancelled`, not
#     `failure`. That is how a supersede is told apart from an abandonment, and
#     why retrying never fights a push.
#   - The attempt budget is finite: after MAX_ATTEMPTS the red stands and the
#     queue problem surfaces instead of looping.
#
# This only picks a job to re-run. It never edits the `rust` aggregator, whose
# `!= success` test stays fail-closed.
#
# Env: RUN_ATTEMPT (default 1), MAX_ATTEMPTS (default 3).

set -euo pipefail

macos_name='Rust (macOS fmt + clippy + test)'
gate_name='Rust (fmt + clippy + test)'
attempt="${RUN_ATTEMPT:-1}"
max="${MAX_ATTEMPTS:-3}"

jobs_json="$(cat)"

# Fail loudly on input that is not a jobs listing: a parse miss must not read
# as "nothing to retry" (the quiet failure this script exists to remove).
printf '%s' "$jobs_json" | jq -e '.jobs | type == "array"' >/dev/null ||
  { echo "::error::input is not a jobs listing" >&2; exit 1; }

pick() { # <name> <jq field>
  printf '%s' "$jobs_json" | jq -r --arg n "$1" \
    '[.jobs[] | select(.name == $n)] | last | '"$2"' // empty'
}

macos_conclusion="$(pick "$macos_name" .conclusion)"
macos_id="$(pick "$macos_name" .id)"
macos_steps="$(pick "$macos_name" '(.steps | length)')"
macos_runner="$(pick "$macos_name" '(.runner_id // 0)')"
gate_conclusion="$(pick "$gate_name" .conclusion)"

if [ -z "$macos_id" ]; then echo "skip no rust-macos job in this run"; exit 0; fi
if [ "$macos_conclusion" != "cancelled" ]; then echo "skip rust-macos concluded '$macos_conclusion'"; exit 0; fi
if [ "$macos_steps" != "0" ]; then echo "skip rust-macos ran $macos_steps steps"; exit 0; fi
if [ "$macos_runner" != "0" ]; then echo "skip rust-macos had a runner"; exit 0; fi
if [ "$gate_conclusion" != "failure" ]; then echo "skip required check concluded '$gate_conclusion', not failure (superseded or cancelled run)"; exit 0; fi
if [ "$attempt" -ge "$max" ]; then echo "skip attempt $attempt of $max used"; exit 0; fi

echo "retry $macos_id"
