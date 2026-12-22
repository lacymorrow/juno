#!/usr/bin/env bash
# LAC-5007 criterion 4: the acceptance test, run as one command.
#
# The claim under test is background mode's whole promise: Juno drafts a mail
# message with two attachments while you are typing somewhere else, and the
# screen you are typing on stays yours.
#
# Three things get asserted, and the middle one has never been tested before.
# The only check on it was `assert!(DRAFT_BODY.contains("visible:true"))`,
# which is a grep over source text: it passes whether or not Mail ever shows a
# window. This script watches Mail instead of reading Rust.
#
#   1. The draft exists and carries both files   (Mail's own count, via argv)
#   2. Its compose window is really on screen     (read off Mail's AX tree)
#   3. Nothing took the front while that happened (frontmost sampled in a
#      tight loop, and a run that sampled nothing says so instead of passing)
#
# It runs the shipped AppleScript, not a transcription of it: DRAFT_BODY is
# extracted from src-tauri/src/agent/tools/mac_apps/mail.rs at run time and
# wrapped exactly as script::wrap does, so the test cannot drift from the code.
#
# Usage:
#   scripts/verify-lac5007.sh              # the three assertions above
#   scripts/verify-lac5007.sh --typist     # also type into a scratch TextEdit
#   scripts/verify-lac5007.sh --keep       # leave the draft open to look at
#   scripts/verify-lac5007.sh --check      # no Mail, no screen: just prove this
#                                          # script still finds the shipped code
#                                          # and still scores a log correctly
#
# Exit: 0 pass, 1 fail, 2 inconclusive (it could not measure, so it must not
# report a pass — the bug this script's ancestor shipped with).
#
# First run only, macOS asks "Terminal wants to control Mail". Click OK. That
# grant is why this is not run from an agent heartbeat: an agent run is a
# shared `node` binary, and granting it Mail would hand every agent on this
# machine your mailbox (LAC-7490).

set -uo pipefail

keep=0
typist=0
check=0
for arg in "$@"; do
	case "$arg" in
	--keep) keep=1 ;;
	--typist) typist=1 ;;
	--check) check=1 ;;
	-h | --help)
		# Every comment line of the header, however long it grows. A fixed
		# range silently stops printing the part that was added last.
		awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
		exit 0
		;;
	*)
		printf 'unknown argument: %s\n' "$arg" >&2
		exit 2
		;;
	esac
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mail_rs="$root/src-tauri/src/agent/tools/mac_apps/mail.rs"
work="$(mktemp -d "${TMPDIR:-/tmp}/lac5007.XXXXXX")"
subject="LAC-5007 harness $(date +%s)"
sentinel="lac5007 typing stays here"
tab="$(printf '\t')"
mail_was_running=0
sampler_pid=""
typist_pid=""
textedit_was_running=0
cleaned=0
drafted=0
fails=()
notes=()

say() { printf '%s\n' "$*"; }
fail() { fails+=("$1"); }
note() { notes+=("$1"); }

inconclusive() {
	say ""
	say "INCONCLUSIVE: $1"
	say "Nothing was asserted. This is not a pass."
	cleanup
	exit 2
}

cleanup() {
	[ "$cleaned" -eq 1 ] && return 0
	cleaned=1
	[ -n "$sampler_pid" ] && kill "$sampler_pid" 2>/dev/null
	# Only talk to Mail if this run actually drafted something. A run that
	# stopped in preflight must not be the thing that launches Mail and puts a
	# permission prompt on the screen.
	if [ "$keep" -eq 0 ] && [ "$drafted" -eq 1 ]; then
		# Close only the message this run made, and never save it.
		osascript -e 'on run argv' \
			-e 'tell application "Mail" to close (every outgoing message whose subject is (item 1 of argv)) saving no' \
			-e 'end run' -- "$subject" >/dev/null 2>&1
		if [ "$mail_was_running" -eq 0 ]; then
			osascript -e 'tell application "Mail" to quit' >/dev/null 2>&1
		fi
	fi
	# Only if this run is what started TextEdit. `close every document saving
	# no` against a TextEdit the person was already using throws away their
	# unsaved text, and no measurement is worth that.
	#
	# The preflight above refuses --typist in that case, so this is redundant
	# today. It is kept, and textedit_was_running is set unconditionally rather
	# than inside that branch, because if the refusal is ever relaxed this is
	# the only thing left between the script and someone's unsaved work.
	if [ "$typist" -eq 1 ] && [ "$drafted" -eq 1 ] && [ "$textedit_was_running" -eq 0 ]; then
		osascript -e 'tell application "TextEdit" to close every document saving no' >/dev/null 2>&1
		osascript -e 'tell application "TextEdit" to quit' >/dev/null 2>&1
	fi
	rm -rf "$work"
}

# The frontmost app right now, as "App — Window". Empty means it could not be
# read, which is counted, never treated as "nothing happened". Used for the
# preflight reading; the measurement itself uses the sampler below.
read_front() {
	osascript <<-'APPLESCRIPT' 2>/dev/null
		tell application "System Events"
			set p to first application process whose frontmost is true
			set appName to name of p
			set winName to "(no window)"
			try
				set winName to name of front window of p
			end try
		end tell
		return appName & " — " & winName
	APPLESCRIPT
}

# The shipped AppleScript, lifted out of mail.rs. The raw string ends on the
# same line as its last statement, which is why this does not look for a lone
# closing delimiter.
extract_draft_body() {
	awk '
		/const DRAFT_BODY: &str = r#"/ { flag = 1; sub(/^.*r#"/, "") }
		flag {
			if (match($0, /"#;/)) { print substr($0, 1, RSTART - 1); exit }
			print
		}
	' "$1"
}

# script::wrap, character for character: on run argv, the separator prelude,
# the body inside one try, and the one error shape.
wrap_script() {
	printf 'on run argv\n'
	printf 'set US to (character id 31)\n'
	printf 'set RS to (character id 30)\n'
	printf 'try\n'
	printf '%s\n' "$1"
	printf 'on error errMsg number errNum\n'
	printf 'return "ERR" & US & (errNum as text) & US & errMsg\n'
	printf 'end try\n'
	printf 'end run\n'
}

# What the draft script answered. Sets kind (ok, err or junk), first and
# second. The field offsets are the easiest thing here to get silently wrong,
# so they are read in one place and have fixtures.
#
# It sets variables rather than printing a row for a caller to split. A row
# split on tab is wrong in a way that reads fine: tab is IFS whitespace, so
# `read` collapses a run of tabs into one separator and an empty field shifts
# everything after it left. An error with no message would arrive as a message
# with no number.
draft_fields() {
	kind=junk
	first=""
	second=""
	local one two
	one="$(printf '%s' "$1" | awk -F"$(printf '\037')" '{ print $2; exit }')"
	two="$(printf '%s' "$1" | awk -F"$(printf '\037')" '{ print $3; exit }')"
	case "$1" in
	OK*)
		kind=ok
		first="$one"
		second="$two"
		;;
	ERR*)
		kind=err
		first="$one"
		second="$two"
		;;
	*) first="$1" ;;
	esac
}

# Score a sampler log against the app that held the front at the start. Sets
# readings, blind, took_front and changed. Same reason as above for setting
# variables rather than printing a row: with an empty took_front, a tab-split
# row hands the app that did take the front to the variable that names Mail,
# and the script then blames Mail for someone else's focus steal.
#
# Counted with awk, not `grep -c`: on an empty file grep prints 0 and exits 1,
# so a `|| printf 0` fallback appends a second 0 and every later -eq test
# errors out instead of comparing. That is how a watcher comes to report a pass
# on no evidence at all, which is the bug this script's ancestor shipped with
# and the reason these four values have fixtures.
#
# "Mail" is matched with its separator, so MailMate and Mailplane are other
# apps taking the screen, not this bug.
front_report() {
	readings=0
	blind=0
	took_front=""
	changed=""
	local line
	# `|| [ -n "$line" ]` because a sampler that was killed mid-write leaves a
	# last line with no newline on it, and a plain read drops that line. The
	# last reading is the one closest to what the draft did, so losing it is
	# the worst one to lose.
	while IFS= read -r line || [ -n "$line" ]; do
		readings=$((readings + 1))
		local who="${line#*"$tab"}"
		[ "$who" = "$line" ] && who=""
		if [ -z "$who" ]; then
			blind=$((blind + 1))
			continue
		fi
		case "$who" in
		# A Mail window the person already had open counts here only if it
		# became frontmost, which is the focus theft this measures.
		"Mail — "* | "Mail")
			[ -z "$took_front" ] && took_front="$who"
			;;
		# Compared on the app name alone. The reading carries the window
		# title too, and a browser tab title that changes mid-run is not the
		# front changing.
		"${2%% — *}" | "${2%% — *} — "*) ;;
		*) [ -z "$changed" ] && changed="$who" ;;
		esac
	done <"$1"
}

trap cleanup EXIT INT TERM

# ------------------------------------------------------------------- --check
# Everything that needs neither Mail nor a screen, so CI can run it on Linux:
# the link between this script and the shipped code, and the scoring of a log.
# If mail.rs is refactored and DRAFT_BODY moves or is renamed, this fails on
# that PR, rather than silently extracting nothing and surfacing weeks later as
# a confusing INCONCLUSIVE on the one machine that can run the real test.
if [ "$check" -eq 1 ]; then
	bad=0
	[ -f "$mail_rs" ] || { say "FAIL: no mail.rs at $mail_rs"; exit 1; }
	body="$(extract_draft_body "$mail_rs")"
	[ -n "$body" ] || { say "FAIL: DRAFT_BODY not found in mail.rs"; exit 1; }
	wrapped="$(wrap_script "$body")"
	# The guard this whole ticket is about: `activate` must stay behind the
	# flag. Unconditional, the draft takes the screen again (LAC-5007).
	for want in 'visible:true' 'make new attachment' 'if bringToFront is "1" then activate' 'on run argv' 'character id 31'; do
		case "$wrapped" in
		*"$want"*) say "  ok      contains: $want" ;;
		*)
			say "  MISSING contains: $want"
			bad=1
			;;
		esac
	done
	# At statement position, so this does not trip on the word inside a
	# comment or a longer name. A draft that sends is not a draft.
	if printf '%s\n' "$body" | grep -qE '^[[:space:]]*send[[:space:]]'; then
		say "  MISSING a draft must never send, and this script has a send statement"
		bad=1
	else
		say "  ok      no send statement in the draft script"
	fi
	printf '%s' "$wrapped" >"$work/wrapped.applescript"
	say "  wrapped script: $(wc -l <"$work/wrapped.applescript" | tr -d ' ') lines, $(wc -c <"$work/wrapped.applescript" | tr -d ' ') bytes"
	if command -v osacompile >/dev/null 2>&1; then
		if osacompile -o "$work/wrapped.scpt" "$work/wrapped.applescript" >/dev/null 2>&1; then
			say "  ok      it compiles as AppleScript"
		else
			say "  FAILED  it does not compile as AppleScript"
			bad=1
		fi
	else
		say "  skipped compile check (no osacompile on this host)"
	fi
	# The scoring fixtures. Four values decide the verdict, and two of the
	# cases below (nothing sampled, everything blind) are the ones that must
	# come out INCONCLUSIVE rather than PASS. They run through the real
	# function and read the variables it sets, so a change to how those are
	# produced is covered, not just the text of a row.
	fixture() { # want "readings|blind|took_front|changed", name, log contents
		local want="$1" name="$2" got
		printf '%s' "$3" >"$work/fixture.log"
		front_report "$work/fixture.log" "Google Chrome — tab"
		got="$readings|$blind|$took_front|$changed"
		if [ "$got" = "$want" ]; then
			say "  ok      scoring: $name"
		else
			say "  WRONG   scoring: $name -> [$got], wanted [$want]"
			bad=1
		fi
	}
	fixture '0|0||' "nothing sampled" ''
	fixture '2|2||' "every sample blind" "$(printf '1\t\n2\t\n')"
	fixture '2|0||' "quiet, front never moved" "$(printf '1\tGoogle Chrome — tab\n2\tGoogle Chrome — tab\n')"
	fixture '2|0|Mail — draft|' "Mail took the front" "$(printf '1\tGoogle Chrome — tab\n2\tMail — draft\n')"
	fixture '2|0||zed — x' "someone else took it" "$(printf '1\tGoogle Chrome — tab\n2\tzed — x\n')"
	fixture '3|1|Mail — d|zed — x' "blind, theft and a change" "$(printf '1\t\n2\tzed — x\n3\tMail — d\n')"
	fixture '2|0||MailMate — inbox' "MailMate is another app, not Mail" "$(printf '1\tGoogle Chrome — tab\n2\tMailMate — inbox\n')"
	fixture '2|0||' "same app, new window title, is not a change" "$(printf '1\tGoogle Chrome — tab\n2\tGoogle Chrome — a page that finished loading\n')"

	reply() { # want "kind|first|second", name, raw reply
		local want="$1" name="$2" got
		draft_fields "$3"
		got="$kind|$first|$second"
		if [ "$got" = "$want" ]; then
			say "  ok      reply: $name"
		else
			say "  WRONG   reply: $name -> [$got], wanted [$want]"
			bad=1
		fi
	}
	us="$(printf '\037')"
	reply 'ok|1|2' "one draft, two files" "OK${us}1${us}2"
	reply 'ok|3|0' "three drafts, no files" "OK${us}3${us}0"
	reply 'err|-1743|Not authorized' "not permitted" "ERR${us}-1743${us}Not authorized"
	reply 'err|-1712|timed out' "timed out" "ERR${us}-1712${us}timed out"
	reply 'err|-1743|' "an error with no message keeps its number" "ERR${us}-1743${us}"
	reply 'junk|something else|' "outside the protocol" "something else"

	if [ "$bad" -eq 0 ]; then
		say "check passed."
	else
		say "check failed."
	fi
	exit "$bad"
fi

# ---------------------------------------------------------------- preflight
[ "$(uname)" = "Darwin" ] || inconclusive "macOS only."
[ -f "$mail_rs" ] || inconclusive "cannot find mail.rs at $mail_rs"

baseline="$(read_front)"
[ -n "$baseline" ] || inconclusive "cannot read the frontmost app. Grant Accessibility to this terminal (System Settings > Privacy & Security > Accessibility), then run it again."
case "$baseline" in
"Mail — "* | "Mail") inconclusive "Mail is already frontmost. Start with the app you would be typing in in front, the way the bug happens." ;;
esac
pgrep -x Mail >/dev/null && mail_was_running=1
pgrep -x TextEdit >/dev/null && textedit_was_running=1
if [ "$typist" -eq 1 ] && [ "$textedit_was_running" -eq 1 ]; then
	inconclusive "TextEdit is already open, and --typist would have to close documents it did not make. Quit TextEdit and run it again, or run without --typist: the frontmost sampler covers the same claim."
fi

# ------------------------------------------------- the shipped bytes, verbatim
body="$(extract_draft_body "$mail_rs")"
[ -n "$body" ] || inconclusive "could not extract DRAFT_BODY from mail.rs. If the constant was renamed, this script needs updating with it."
case "$body" in
*"visible:true"*) ;;
*) inconclusive "the extracted DRAFT_BODY has no visible:true. Extraction is wrong, or the draft no longer opens a window." ;;
esac

wrap_script "$body" >"$work/draft.applescript"

# Two real files, because an attachment count of 2 should mean two files Mail
# could actually read.
for n in 1 2; do
	printf '%%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\ntrailer<</Root 1 0 R>>\n%%%%EOF\n' >"$work/lac5007-$n.pdf"
done

# -------------------------------------------------------------- the measurement
: >"$work/front.log"
# One long-lived osascript, not a shell loop that re-spawns it. Re-spawning
# costs ~250ms a sample, which leaves a quarter-second hole a focus steal can
# hide in; this samples about ten times a second (measured) from one process.
# `log` writes each reading to stderr, so lines arrive live rather than at the
# end, and a sampler that dies is visible as a log that stopped growing.
cat >"$work/sampler.applescript" <<-'APPLESCRIPT'
	on run argv
		repeat (item 1 of argv) as integer times
			tell application "System Events"
				set p to first application process whose frontmost is true
				set a to name of p
				set w to "(no window)"
				try
					set w to name of front window of p
				end try
			end tell
			log ((time of (current date)) as text) & tab & a & " — " & w
			delay 0.02
		end repeat
	end run
APPLESCRIPT
# Bounded on purpose. The trap stops the sampler on every ordinary exit, but a
# SIGKILL skips the trap, and then this osascript would keep polling System
# Events with nobody reading it. 2400 readings is about four and a half minutes
# at the measured rate of roughly nine a second. That is deliberately longer
# than the 90s script::SCRIPT_TIMEOUT plus the 3s window poll: the failure that
# costs a measurement is the sampler stopping before the draft does, and a slow
# Mac can take longer than the nominal timings. Four minutes still bounds the
# leak from a SIGKILL to something nobody has to notice.
osascript "$work/sampler.applescript" 2400 2>>"$work/front.log" &
sampler_pid=$!
sleep 0.4

if [ "$typist" -eq 1 ]; then
	osascript -e 'tell application "TextEdit" to activate' \
		-e 'tell application "TextEdit" to make new document' >/dev/null 2>&1
	sleep 1
	osascript -e 'on run argv' \
		-e 'tell application "System Events" to keystroke (item 1 of argv)' \
		-e 'end run' -- "$sentinel" >/dev/null 2>&1 &
	typist_pid=$!
fi

say "Drafting \"$subject\" with two attachments, background mode (front flag 0)."
say "Frontmost at the start: $baseline"
say ""

drafted=1
raw="$(osascript "$work/draft.applescript" \
	"" "$subject" "A draft made while you were working. LAC-5007." "0" \
	"$work/lac5007-1.pdf" "$work/lac5007-2.pdf" 2>&1)"
status=$?

# Wait for the keystrokes before stopping the sampler, not after: typing can
# outlast the draft, and a focus change during that tail is exactly what this
# measures.
[ -n "$typist_pid" ] && wait "$typist_pid" 2>/dev/null
sleep 0.5
kill "$sampler_pid" 2>/dev/null
wait "$sampler_pid" 2>/dev/null
sampler_pid=""

# ------------------------------------------------------- 1. the draft itself
draft_fields "$raw"
open_count=0
attached=0
case "$kind" in
ok)
	open_count="$first"
	attached="$second"
	;;
err)
	case "$first" in
	-1743) inconclusive "Mail refused the Apple event (-1743). Allow this terminal to control Mail in System Settings > Privacy & Security > Automation, then run it again." ;;
	-1712) inconclusive "Mail did not answer in time (-1712), which is what an unanswered permission dialog looks like. Check the screen for a prompt." ;;
	*) fail "the draft script failed: error $first, $second" ;;
	esac
	;;
*)
	[ "$status" -ne 0 ] && inconclusive "osascript itself failed before the script ran: $raw"
	fail "the script answered outside its protocol: $raw"
	;;
esac

[ "${open_count:-0}" -ge 1 ] 2>/dev/null || fail "Mail reports no open draft with that subject (count $open_count)."
if [ "${attached:-0}" -eq 2 ] 2>/dev/null; then
	note "both files attached"
else
	fail "the draft carries $attached attachments, expected 2."
fi

# --------------------------------------- 2. the window, read off Mail's AX tree
# This is the assertion that never existed. Mail's own scripting would answer
# from the same object the draft was made from, so it is asked through the
# accessibility tree instead: a window Mail is drawing, or nothing.
# Polled, not read once. A slow Mac can take a moment to draw the window, and a
# single read right after the script returns would call that a FAIL.
ax_windows=""
for _ in 1 2 3 4 5 6; do
	ax_windows="$(osascript -e 'tell application "System Events" to tell process "Mail" to get name of every window' 2>&1)"
	case "$ax_windows" in
	*"$subject"*) break ;;
	esac
	sleep 0.5
done
case "$ax_windows" in
*"$subject"*) note "compose window is on screen, titled with the subject" ;;
*"not allowed assistive"* | *"-25211"*) inconclusive "cannot read Mail's windows: grant Accessibility to this terminal, then run it again." ;;
*) fail "no compose window named \"$subject\" in Mail's window list. Mail has: ${ax_windows:-(none)}. visible:true did not put a window on screen." ;;
esac

# ------------------------------------------------------- 3. who had the front
front_report "$work/front.log" "$baseline"

if [ "$readings" -eq 0 ] || [ "$readings" -eq "$blind" ]; then
	inconclusive "the frontmost watcher read nothing ($readings samples, $blind blind). It cannot report that nothing took the screen."
fi

if [ -n "$took_front" ]; then
	fail "Mail took the front: $took_front"
else
	note "Mail never had the front across $readings samples"
fi
[ -n "$changed" ] && note "the front did change, to: $changed (not Mail, so not this bug, but worth a look)"

# --------------------------------------------------------- the typist, if asked
if [ "$typist" -eq 1 ]; then
	# The typist was already waited for, before the sampler stopped.
	typed="$(osascript -e 'tell application "System Events" to tell process "TextEdit" to get value of text area 1 of scroll area 1 of window 1' 2>/dev/null)"
	case "$typed" in
	*"$sentinel"*) note "the typed sentence landed in TextEdit, whole" ;;
	*) fail "typing did not land in TextEdit. It holds: ${typed:-(empty)}" ;;
	esac
fi

# -------------------------------------------------------------------- verdict
say "Measured:"
# ${a[@]+"${a[@]}"} because macOS /bin/bash is 3.2, where expanding an empty
# array under `set -u` aborts. A failing run can measure nothing worth noting,
# and crashing instead of printing the FAIL list loses the one output that
# matters most.
for n in ${notes[@]+"${notes[@]}"}; do say "  - $n"; done
say ""
if [ "${#fails[@]}" -eq 0 ]; then
	say "PASS. The draft opened with both files, its window is on screen, and nothing took the front."
	exit 0
fi
say "FAIL:"
for f in ${fails[@]+"${fails[@]}"}; do say "  - $f"; done
exit 1
