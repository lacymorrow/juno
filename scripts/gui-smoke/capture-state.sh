#!/bin/bash
# usage: capture-state.sh <app-binary> <signedin|signedout|notinstalled> <outdir>
# Launches a real Juno build under a throwaway HOME, captures its window only
# (screencapture -l, so no desktop content), and fails if the capture is blank.
set -euo pipefail
BIN=$1; STATE=$2; OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"
# Match the app by command-line prefix. Unanchored, pgrep -f would also match
# this script and its shells, whose arguments contain $BIN.
PAT="^$(printf '%s' "$BIN" | sed 's/[][\.*^$+?(){}|/]/\\&/g')"
app_pids() { pgrep -f "$PAT" || true; }
# A leftover process from an earlier state would be matched below and its window
# captured under this state's name (run 47419435464: signedout reused signedin's
# window). Never launch while one exists.
if [ -n "$(app_pids)" ]; then
  echo "FAIL: app process already running before launch: $(app_pids | tr '\n' ' ')"; exit 1
fi
H=$(mktemp -d "${TMPDIR:-/tmp}/juno-smoke-home.XXXXXX")
D="$H/Library/Application Support/com.juno.desktop"
mkdir -p "$H/.local/bin" "$D"
# Onboarding's "Connect Your AI" step reads the Claude CLI (binary on PATH, then
# `claude auth status --json`) and Copilot (a GitHub token). It no longer reads a
# Codex sign-in, which is why the old fixture left two states identical (LAC-9826).
# signedin  : claude present, loggedIn true  (Juno picks it, shows step 1 Welcome)
# signedout : claude present, loggedIn false (row asks to sign in)
# notinstalled: no claude at all             (row offers to install)
# Copilot is validated over the network, so it stays absent in every state.
if [ "$STATE" != notinstalled ]; then
  LOGGED_IN=false; [ "$STATE" = signedin ] && LOGGED_IN=true
  # Every call is appended to $H/claude-calls.log so the script can prove the app
  # asked (LAC-9889). Anything but --version or auth status is also printed to
  # stderr, which lands in run-STATE.log, instead of exiting 0 unseen.
  cat > "$H/.local/bin/claude" <<STUB
#!/bin/sh
echo "\$*" >> "$H/claude-calls.log"
if [ "\$1" = "--version" ]; then echo "2.1.0 (Claude Code)"; exit 0; fi
if [ "\$1 \$2" = "auth status" ]; then
  echo '{"loggedIn":$LOGGED_IN,"authMethod":"claude.ai","email":"smoke@example.com"}'
  exit 0
fi
echo "claude stub: unexpected call: \$*" >&2
exit 0
STUB
  chmod +x "$H/.local/bin/claude"
fi
echo '{"last_phase":"api-key"}' > "$D/onboarding_analytics.json"

(cd "$H" && HOME="$H" PATH=/usr/bin:/bin nohup "$BIN" >"$OUT/run-$STATE.log" 2>&1 & echo $! > "$H/pid")
PID=$(cat "$H/pid")
# The app re-execs itself, so $PID alone leaves the sibling alive. Kill every
# match, wait for none to remain, and fail loudly if one survives SIGKILL.
cleanup() {
  local rc=$? i
  for sig in TERM KILL; do
    # shellcheck disable=SC2046
    kill -"$sig" "$PID" $(app_pids) 2>/dev/null || true
    for i in $(seq 1 10); do [ -z "$(app_pids)" ] && break; sleep 0.5; done
    [ -z "$(app_pids)" ] && break
  done
  if [ -n "$(app_pids)" ]; then echo "FAIL: leaked app processes: $(app_pids | tr '\n' ' ')"; rc=1; fi
  rm -rf "$H"
  exit "$rc"
}
trap cleanup EXIT

# Poll for the window instead of sleeping a fixed time.
WIN=""
for _ in $(seq 1 40); do
  # The launched pid can exit after the re-exec while the app lives on under a new
  # one, so alive = $PID still exists OR any process matches the binary. $PID alone
  # covers the instant between fork and exec, before pgrep can match. A dead $PID is
  # never passed on: its number could be recycled.
  LIVE=$(app_pids | tr '\n' ' ')
  PIDS="$LIVE"
  if kill -0 "$PID" 2>/dev/null; then PIDS="$PID $LIVE"; fi
  [ -n "${PIDS// /}" ] || { echo "FAIL: app exited early (see run-$STATE.log)"; exit 1; }
  # shellcheck disable=SC2086
  WIN=$(swift "$HERE/find-window.swift" $PIDS 2>/dev/null || true)
  [ -n "$WIN" ] && break
  sleep 1
done
[ -n "$WIN" ] || { echo "FAIL: no window found for pid $PID"; swift "$HERE/dump-windows.swift" "$PID" || true; screencapture -x "$OUT/$STATE-fullscreen-debug.png" || true; exit 1; }
# A window can exist before its webview paints (title bar over a white body).
# Retake until the content check passes, up to a deadline; the check itself stays
# strict, so a window that never paints still fails the job.
PNG="$OUT/$STATE.png"
echo "state=$STATE pid=$PID win=$WIN"
ok=0
for try in $(seq 1 15); do
  sleep 2
  # A capture can fail while the window is still being composited; retry like an unpainted one.
  if screencapture -x -o -l "$WIN" "$PNG" && swift "$HERE/check-png.swift" "$PNG"; then ok=1; break; fi
  echo "try $try: not painted yet"
done
[ "$ok" = 1 ] || { echo "FAIL: $STATE never produced a painted window"; exit 1; }
# Sign-in detection must have run, or signedin proves nothing: it lands on Welcome
# either way, so a broken `claude auth status` parse would still paint (LAC-9889).
# The calls file is the stub's own record of what the app asked.
if [ "$STATE" != notinstalled ]; then
  if ! grep -qx 'auth status.*' "$H/claude-calls.log" 2>/dev/null; then
    echo "FAIL: $STATE never ran 'claude auth status' (calls: $(tr '\n' ';' < "$H/claude-calls.log" 2>/dev/null || echo none))"; exit 1
  fi
fi
if [ -f "$H/claude-calls.log" ]; then
  cp "$H/claude-calls.log" "$OUT/claude-calls-$STATE.log"
  grep -vxE -e '--version.*' -e 'auth status.*' "$H/claude-calls.log" | sed 's/^/WARN: unexpected claude call: /' || true
fi
