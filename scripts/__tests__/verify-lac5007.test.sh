#!/usr/bin/env bash
# shellcheck disable=SC2015
# Behaviour tests for scripts/verify-lac5007.sh.
#
# The script itself needs Mail, a screen and an Automation grant, so none of it
# runs in CI. Its `--check` mode is the part that does: the link between the
# script and the shipped AppleScript, and the scoring of a sampler log. Both
# have already been wrong once each in this script's own history, which is why
# they have fixtures rather than a comment.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../verify-lac5007.sh"
mail_rs_rel="src-tauri/src/agent/tools/mac_apps/mail.rs"
pass=0
fail=0
ok() { pass=$((pass + 1)); }
bad() {
	fail=$((fail + 1))
	echo "FAIL: $1" >&2
}

# A throwaway tree holding just the script and a copy of mail.rs, so a test can
# edit the Rust without touching the repo.
fixture_tree() {
	local t
	t="$(mktemp -d)"
	mkdir -p "$t/scripts" "$t/$(dirname "$mail_rs_rel")"
	cp "$script" "$t/scripts/"
	cp "$here/../../$mail_rs_rel" "$t/$mail_rs_rel"
	printf '%s' "$t"
}

expect_exit() { # want name tree
	local want="$1" name="$2" tree="$3" got
	"$tree/scripts/verify-lac5007.sh" --check >"$tree/out.txt" 2>&1
	got=$?
	if [ "$got" = "$want" ]; then
		ok
	else
		bad "$name: want exit $want, got $got"
		sed 's/^/    /' "$tree/out.txt" >&2
	fi
}

# The real tree passes.
t="$(fixture_tree)"
expect_exit 0 "unmodified tree passes --check" "$t"
grep -q "it compiles as AppleScript\|no osacompile" "$t/out.txt" && ok || bad "compile leg did not report either way"
rm -rf "$t"

# The regression this ticket is about: `activate` must stay behind the flag. If
# it ever goes unconditional again, the draft takes the person's screen.
t="$(fixture_tree)"
perl -pi -e 's/if bringToFront is "1" then activate/activate/' "$t/$mail_rs_rel"
expect_exit 1 "unconditional activate is caught" "$t"
grep -q 'MISSING contains: if bringToFront is "1" then activate' "$t/out.txt" && ok || bad "no line naming the activate guard"
rm -rf "$t"

# The window is what makes a draft visible without fronting Mail.
t="$(fixture_tree)"
perl -pi -e 's/visible:true/visible:false/' "$t/$mail_rs_rel"
expect_exit 1 "visible:true removed is caught" "$t"
rm -rf "$t"

# A draft that sends is not a draft.
t="$(fixture_tree)"
perl -pi -e 's/set n to count of \(outgoing messages/send m\nset n to count of (outgoing messages/' "$t/$mail_rs_rel"
expect_exit 1 "a send in the draft script is caught" "$t"
grep -q "must never send" "$t/out.txt" && ok || bad "no line naming the send"
rm -rf "$t"

# Attachments are item 2 of the four the ticket asked for.
t="$(fixture_tree)"
perl -pi -e 's/make new attachment/make new nothing/' "$t/$mail_rs_rel"
expect_exit 1 "attachment line removed is caught" "$t"
rm -rf "$t"

# A rename or refactor that moves the constant must fail here, on that PR,
# rather than weeks later as an INCONCLUSIVE on the one machine that can run it.
t="$(fixture_tree)"
perl -pi -e 's/const DRAFT_BODY/const DRAFT_SCRIPT/' "$t/$mail_rs_rel"
expect_exit 1 "a renamed constant is caught" "$t"
grep -q "DRAFT_BODY not found" "$t/out.txt" && ok || bad "no line naming the missing constant"
rm -rf "$t"

# No mail.rs at all.
t="$(mktemp -d)"
mkdir -p "$t/scripts"
cp "$script" "$t/scripts/"
expect_exit 1 "a missing mail.rs is caught" "$t"
rm -rf "$t"

# Scoring and reply fixtures run inside --check; this asserts they ran at all,
# so deleting them cannot quietly shrink the check to nothing.
t="$(fixture_tree)"
"$t/scripts/verify-lac5007.sh" --check >"$t/out.txt" 2>&1
scored=$(grep -c "ok      scoring:" "$t/out.txt")
replied=$(grep -c "ok      reply:" "$t/out.txt")
[ "$scored" -ge 6 ] && ok || bad "expected at least 6 scoring fixtures, saw $scored"
[ "$replied" -ge 5 ] && ok || bad "expected at least 5 reply fixtures, saw $replied"
grep -q "nothing sampled" "$t/out.txt" && ok || bad "the zero-evidence fixture is gone"
grep -q "every sample blind" "$t/out.txt" && ok || bad "the all-blind fixture is gone"
rm -rf "$t"

# Arguments.
"$script" --bogus >/dev/null 2>&1
[ "$?" = 2 ] && ok || bad "an unknown argument should exit 2"
"$script" --help 2>/dev/null | grep -q "acceptance test" && ok || bad "--help should print the usage block"

echo "passed=$pass failed=$fail"
[ "$fail" -eq 0 ]
