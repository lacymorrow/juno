#!/usr/bin/env bash
# Exercise juno-build.sh's not_acquired_annotation against a stubbed `gh`.
#
# Why this test exists. GitHub's macOS arm64 pool sometimes concludes a job
# without ever assigning a machine. The run then reads `cancelled`, no runner,
# zero steps, zero billed minutes - which is BYTE-IDENTICAL to a run somebody
# cancelled by hand (measured on runs 51095399624 and 49826472952, LAC-10636).
# The only discriminator is one sentence in the check-run annotation, so
# `juno-build` reads that instead of guessing from the shape. Get it wrong in
# the permissive direction and the script re-dispatches a build somebody meant
# to stop, fighting build-branch.yml's own `cancel-in-progress` group.
#
# The thing most likely to drift is the API response shape and the two jq
# expressions that walk it, so the stub applies the CALLER'S OWN `--jq` to a
# fixture rather than returning a canned answer. A test that answered the jq
# itself would go green against a broken expression.
#
# Each case asserts the stub was reached, because every negative assertion here
# ("returns nothing") also passes when nothing was read at all.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
script="scripts/juno-build.sh"
[[ -f "$script" ]] || { echo "cannot find $script from $PWD" >&2; exit 1; }
command -v jq >/dev/null || { echo "this test needs jq" >&2; exit 1; }

stub=$(mktemp -d)
trap 'rm -rf "$stub"' EXIT
mkdir -p "$stub/bin" "$stub/fx"

# Stubbed gh. `auth status` succeeds so the script can be sourced; `api` reads
# the fixture for the requested path and applies the caller's --jq to it. A
# missing fixture is a non-zero exit with the error on stdout, which is what the
# real gh does, and is the "API hiccup" case the function has to survive.
cat > "$stub/bin/gh" <<'GH'
#!/usr/bin/env bash
set -uo pipefail
printf '%s\n' "$*" >> "$STUB/calls"
case "${1:-}" in
  auth) exit 0 ;;
  api)
    path="${2:-}"
    jqexpr=""
    shift 2
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --jq) jqexpr="${2:-}"; shift 2 ;;
        *) shift ;;
      esac
    done
    fx="$STUB/fx/$(printf '%s' "$path" | tr '/' '_').json"
    if [ ! -f "$fx" ]; then echo "gh stub: no fixture for $path" ; exit 22; fi
    jq -r "$jqexpr" "$fx"
    ;;
  *) echo "gh stub: unexpected invocation: $*" >&2; exit 9 ;;
esac
GH
chmod +x "$stub/bin/gh"

pass=0 fail=0
ok()  { printf '  ok   %s\n' "$1"; pass=$((pass + 1)); }
bad() { printf '  FAIL %s\n     %s\n' "$1" "$2"; fail=$((fail + 1)); }

# Real if/else, not `cond && ok || bad`: that chain runs `bad` when `ok` itself
# fails, which turns a reporting bug into a phantom test failure (SC2015).
is()       { if [[ "$2" == "$3" ]]; then ok "$1"; else bad "$1" "expected '$3', got '$2'"; fi; }
is_empty() { if [[ -z "$2" ]]; then ok "$1"; else bad "$1" "expected nothing, got '$2'"; fi; }
is_set()   { if [[ -n "$2" ]]; then ok "$1"; else bad "$1" "expected a sentence, got nothing"; fi; }
asked()    { if grep -qF -- "$2" "$stub/calls"; then ok "$1"; else bad "$1" "gh was never called with: $2"; fi; }
unasked()  { if grep -qF -- "$2" "$stub/calls"; then bad "$1" "gh was called and should not have been: $2"; else ok "$1"; fi; }

fixture() { # fixture <api-path> <json>
  printf '%s' "$2" > "$stub/fx/$(printf '%s' "$1" | tr '/' '_').json"
}
reset() { rm -f "$stub"/fx/*.json "$stub/calls"; : > "$stub/calls"; }

# Each call runs in a fresh process, so one case cannot leak into the next and a
# `set -e` abort inside the function shows up here as a non-zero exit rather
# than as a silently empty answer. The driver is a file rather than
# `bash -c '...'` only because the single-quoted form is an SC2016 finding.
cat > "$stub/driver" <<'DRV'
#!/usr/bin/env bash
set -uo pipefail
JUNO_BUILD_LIB=1 source "$JB_SCRIPT" >/dev/null 2>&1
not_acquired_annotation "$1"
DRV
chmod +x "$stub/driver"
annotation_for() {
  env PATH="$stub/bin:$PATH" STUB="$stub" JB_SCRIPT="$PWD/$script" "$stub/driver" "$1"
}

# Fixture paths are keyed by the API path the script actually requests, so they
# have to use the script's own `repo`, not a copy of it. Hardcoding
# `lacymorrow/juno` here would make every case fail confusingly the day that
# changes. Read it out of the script the same way the driver does.
cat > "$stub/repo-probe" <<'PRB'
#!/usr/bin/env bash
set -uo pipefail
JUNO_BUILD_LIB=1 source "$JB_SCRIPT" >/dev/null 2>&1
printf '%s' "${repo:-}"
PRB
chmod +x "$stub/repo-probe"
repo=$(env PATH="$stub/bin:$PATH" STUB="$stub" JB_SCRIPT="$PWD/$script" "$stub/repo-probe")
# Tripwire: an empty read would turn every fixture path into `repos//...`, which
# no case would match, and all nine would fail for a reason none of them names.
[[ -n "$repo" ]] || { echo "could not read \$repo from $script" >&2; exit 1; }

jobs_json() { # jobs_json <id:conclusion> ...
  local out="" j id concl
  for j in "$@"; do
    id="${j%%:*}"; concl="${j##*:}"
    out="$out{\"id\":$id,\"conclusion\":\"$concl\",\"runner_name\":null,\"steps\":[]},"
  done
  printf '{"total_count":%d,"jobs":[%s]}' "$#" "${out%,}"
}
annotations_json() { # annotations_json <message> ...
  local out="" m
  for m in "$@"; do
    out="$out{\"annotation_level\":\"failure\",\"message\":$(jq -Rn --arg m "$m" '$m')},"
  done
  printf '[%s]' "${out%,}"
}

NOT_ACQUIRED='The job was not acquired by Runner of type hosted even after multiple attempts'
CAPACITY='Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.'
CANCELED='The run was canceled by @lacymorrow.'

echo "juno-build: not_acquired_annotation"

# 1. The real starvation, as seen on run 51095399624. GitHub attaches the
#    capacity notice alongside it, so the acquisition sentence is not first.
reset
fixture "repos/$repo/actions/runs/1/jobs" "$(jobs_json 11:cancelled)"
fixture "repos/$repo/check-runs/11/annotations" "$(annotations_json "$CAPACITY" "$NOT_ACQUIRED")"
got=$(annotation_for 1 || true)
is "a starved run returns the acquisition sentence" "$got" "$NOT_ACQUIRED"
asked "  and it got there by reading the annotation" "check-runs/11/annotations"

# 2. THE case this function exists for. Run 49826472952: cancelled by hand,
#    identical job shape, and GitHub attached the capacity notice to it too.
#    Matching the shape, or the capacity notice, re-dispatches a build somebody
#    deliberately stopped.
reset
fixture "repos/$repo/actions/runs/2/jobs" "$(jobs_json 22:cancelled)"
fixture "repos/$repo/check-runs/22/annotations" "$(annotations_json "$CANCELED" "$CAPACITY")"
got=$(annotation_for 2 || true)
is_empty "a hand-cancelled run returns nothing, despite the same shape" "$got"
asked "  and that verdict was read, not assumed" "check-runs/22/annotations"

# 3. The capacity notice alone is not starvation. It is advisory and appears on
#    healthy slow builds.
reset
fixture "repos/$repo/actions/runs/3/jobs" "$(jobs_json 33:failure)"
fixture "repos/$repo/check-runs/33/annotations" "$(annotations_json "$CAPACITY")"
got=$(annotation_for 3 || true)
is_empty "the macOS capacity notice alone is not starvation" "$got"

# 4. A `skipped` job never wanted a runner. Its annotation carries the
#    acquisition sentence here on purpose: if the conclusion filter stopped
#    working, this case would start passing the sentence through.
reset
fixture "repos/$repo/actions/runs/4/jobs" "$(jobs_json 44:skipped)"
fixture "repos/$repo/check-runs/44/annotations" "$(annotations_json "$NOT_ACQUIRED")"
got=$(annotation_for 4 || true)
is_empty "a skipped job is excluded even carrying the sentence" "$got"
unasked "  and is not even asked about" "check-runs/44/annotations"

# 5. Several jobs, the starved one last. Proves the loop keeps going instead of
#    deciding on the first job it sees.
reset
fixture "repos/$repo/actions/runs/5/jobs" "$(jobs_json 51:failure 52:cancelled)"
fixture "repos/$repo/check-runs/51/annotations" "$(annotations_json 'Process completed with exit code 1.')"
fixture "repos/$repo/check-runs/52/annotations" "$(annotations_json "$NOT_ACQUIRED")"
got=$(annotation_for 5 || true)
is "a later job's annotation is still found" "$got" "$NOT_ACQUIRED"

# 6. GitHub has changed this sentence's casing before; the match is
#    deliberately case-insensitive.
reset
fixture "repos/$repo/actions/runs/6/jobs" "$(jobs_json 66:cancelled)"
fixture "repos/$repo/check-runs/66/annotations" \
  "$(annotations_json 'The job was NOT ACQUIRED by Runner of type hosted')"
got=$(annotation_for 6 || true)
is_set "the match ignores case" "$got"

# 6b. The match is anchored on `job was not acquired by Runner`, not the looser
#     `not acquired by Runner`. This message is synthetic - GitHub has not been
#     observed emitting it - but without this case the anchor is untested, and
#     dropping it back to the loose phrase would still pass every case above.
#     The cost of a false positive here is one extra dispatch, not a wrong
#     build, which is why the anchor is the whole guard and not a hard filter.
reset
fixture "repos/$repo/actions/runs/61/jobs" "$(jobs_json 611:cancelled)"
fixture "repos/$repo/check-runs/611/annotations" \
  "$(annotations_json 'This workflow was not acquired by Runner administrators for review.')"
got=$(annotation_for 61 || true)
is_empty "a loose 'not acquired by Runner' mention is not starvation" "$got"
asked "  and that verdict was read, not assumed" "check-runs/611/annotations"

# 7. An unreadable annotations endpoint must fail CLOSED and still return 0.
#    Returning non-zero would abort the caller under `set -e`; inventing a
#    diagnosis would blame GitHub for a real build failure.
reset
fixture "repos/$repo/actions/runs/7/jobs" "$(jobs_json 77:cancelled)"
# no annotations fixture: the stub exits 22 with an error body, as gh does
if got=$(annotation_for 7); then
  is_empty "an unreadable annotation returns nothing, exit 0" "$got"
else
  bad "an unreadable annotation returns nothing, exit 0" "exited non-zero, which aborts the caller under set -e"
fi

# 8. Same for the jobs listing itself.
reset
if got=$(annotation_for 8); then
  is_empty "an unreadable jobs listing returns nothing, exit 0" "$got"
else
  bad "an unreadable jobs listing returns nothing, exit 0" "exited non-zero, which aborts the caller under set -e"
fi

# 9. A run with no jobs at all. The `while read` body never runs, so the
#    function's status is the loop's own - 0. Pinned because the caller does
#    `starved=$(not_acquired_annotation "$run")` under `set -e`, so any future
#    edit that leaves a non-zero status here kills the script on the one path
#    that was trying to explain why the build failed.
reset
fixture "repos/$repo/actions/runs/9/jobs" '{"total_count":0,"jobs":[]}'
if got=$(annotation_for 9); then
  is_empty "a run with no jobs returns nothing, exit 0" "$got"
else
  bad "a run with no jobs returns nothing, exit 0" "exited non-zero, which aborts the caller under set -e"
fi

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
