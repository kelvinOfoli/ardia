#!/usr/bin/env bash
set -euo pipefail

usage="usage: handoff-race.sh <React Native app> <GPUI app>
  The race the GPUI app's start can lose: it checks the engine lock, then the React Native app takes the folder
  before the GPUI app's engine starts. ARDIA_TEST_ENGINE_GATE holds the GPUI app (a scratch instance) after its check
  until the React Native app is running on the same folder; then its engine hands the launch over and never starts.
  It must quit without reading or writing the folder: no onboarding.json for a folder that has a session but none,
  no telemetry or control socket of its own, no session save, no copy of the React Native documents and no adoption
  marker. ARDIA_TEST_ADOPT=1 makes this scratch instance adopt the folder like an installed copy (a copy whose bundle
  id isn't the release one honours it). Then the second race: the React Native app holds the folder after the GPUI
  app's lock check, changes its session and writes a document, and quits before the GPUI engine starts. The GPUI app
  snapshots and opens the folder only once its engine holds it, so its adoption copy holds that write, the running
  app shows the session's new tab (its page is requested from a local server) and the session on disk keeps it
  after the GPUI app quits. A refused start leaves no singleton behind. Last, SIGTERM (what logout and reboot send)
  to a running GPUI app must run its session-end drain, change nothing it owns after that, and leave a lock the next
  start recovers."
react_native="${1:?$usage}"
gpui="${2:?$usage}"
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/lib/harness.sh"
work="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/ac-handoff-race.XXXXXX")" && pwd -P)"
data="$work/data"
gate="$work/gate"
gpui_pid=""
server=""
cleanup() {
  "$harness_root/scripts/agent/ac" quit "$data" >/dev/null 2>&1 || true
  [ -n "$gpui_pid" ] && { kill -KILL "$gpui_pid"; wait "$gpui_pid"; } 2>/dev/null || true
  [ -n "$server" ] && { kill "$server"; wait "$server"; } 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
status=0
quit_pid() {
  local pid="$1" deadline
  osascript -l JavaScript -e "ObjC.import('AppKit'); const a = \$.NSRunningApplication.runningApplicationWithProcessIdentifier($pid); a.isNil() ? 'none' : a.terminate" >/dev/null 2>&1 || true
  deadline=$((SECONDS + 15))
  while kill -0 "$pid" 2>/dev/null && [ $SECONDS -lt $deadline ]; do sleep 0.2; done
  kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null
  deadline=$((SECONDS + 5))
  while kill -0 "$pid" 2>/dev/null && [ $SECONDS -lt $deadline ]; do sleep 0.2; done
  kill -KILL "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}
check() { if [ "$2" = 1 ]; then echo "PASS  $1${3:+  ($3)}"; else echo "FAIL  $1${3:+  ($3)}"; status=1; fi; }
copy() {
  ditto "$1" "$2"
  /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier com.ardia.browser.handoffrace" "$2/Contents/Info.plist"
  codesign --force --deep --sign - "$2" 2>/dev/null
}
copy "$react_native" "$work/react-native/Ardia.app"
copy "$gpui" "$work/gpui/Ardia.app"

"$harness_root/scripts/agent/ac" launch "$work/react-native/Ardia.app" --data "$data" --js none --no-wait >/dev/null
deadline=$((SECONDS + 90))
until [ -f "$data/session.json" ] || [ $SECONDS -ge $deadline ]; do sleep 0.5; done
"$harness_root/scripts/agent/ac" quit "$data" >/dev/null
[ -f "$data/session.json" ] && ok=1 || ok=0
check "the React Native app left a session" $ok
rm -f "$data/onboarding.json"
listing() {
  (
    cd "$data" || exit 1
    find . -type f ! -path ./ardia.lock ! -path './Backups/*' -exec shasum -a 256 {} + 2>/dev/null
    find . -mindepth 1 -type d ! -path ./Backups ! -path './Backups/*' -print
    find . -type l ! -path './Backups/*' -print | while IFS= read -r link; do printf 'link %s -> %s\n' "$link" "$(readlink "$link")"; done
  ) | LC_ALL=C sort
}
before_gpui="$(listing)"

gpui_exe="$work/gpui/Ardia.app/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$work/gpui/Ardia.app/Contents/Info.plist")"
ARDIA_DATA_DIR="$data" ARDIA_BACKGROUND=1 ARDIA_TEST_ENGINE_GATE="$gate" ARDIA_TEST_ADOPT=1 RUST_LOG=info "$gpui_exe" > "$work/gpui.log" 2>&1 &
gpui_pid=$!
deadline=$((SECONDS + 60))
until grep -q "before the engine starts" "$work/gpui.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.2; done
grep -q "before the engine starts" "$work/gpui.log" && ok=1 || ok=0
check "the GPUI app passed its lock check and waits at the gate" $ok "$(tail -2 "$work/gpui.log" | tr '\n' ' ' | cut -c1-200)"
at_gate="$(listing)"
written="$(diff <(printf '%s\n' "$before_gpui") <(printf '%s\n' "$at_gate") | sed -n -E 's/^([<>]) /\1 /p' | tr '\n' ';')"
check "before its engine owns the folder, the GPUI app has written nothing anywhere in it, profiles included, but its own ardia.lock" "$([ -z "$written" ] && echo 1 || echo 0)" "$written"
[ ! -e "$data/Backups" ] && [ ! -e "$data/gpui-adopted.json" ] && ok=1 || ok=0
check "in particular no copy of the React Native documents and no adoption marker" $ok "$(ls -A "$data/Backups" 2>/dev/null | tr '\n' ' ')"
[ ! -e "$data/onboarding.json" ] && ok=1 || ok=0
check "in particular no onboarding.json for a folder with a session and none" $ok

"$harness_root/scripts/agent/ac" launch "$work/react-native/Ardia.app" --data "$data" --js none --no-wait >/dev/null
deadline=$((SECONDS + 90))
until [ -S "$data/Chromium/SingletonSocket" ] || [ $SECONDS -ge $deadline ]; do sleep 0.5; done
holder="$(readlink "$data/Chromium/SingletonLock" 2>/dev/null || true)"
check "the React Native app now holds the engine lock" "$([ -n "$holder" ] && echo 1 || echo 0)" "$holder"

touch "$gate"
deadline=$((SECONDS + 90))
until ! kill -0 "$gpui_pid" 2>/dev/null || [ $SECONDS -ge $deadline ]; do sleep 0.2; done
if kill -0 "$gpui_pid" 2>/dev/null; then
  check "the GPUI app quits once its engine hands the launch over" 0 "still running after 90 s"
else
  wait "$gpui_pid" && code=0 || code=$?
  gpui_pid=""
  check "the GPUI app quits once its engine hands the launch over" 1 "exit $code"
fi
grep -q "the engine never held the profile" "$work/gpui.log" && ok=1 || ok=0
check "it knew its engine never held the profile, though ChromeMain returned 0" $ok
grep -qE "control socket|telemetry (on|started)|session saved" "$work/gpui.log" && ok=0 || ok=1
check "it started no control socket or telemetry and saved no session" $ok "$(grep -E "control socket|telemetry|session saved" "$work/gpui.log" | awk 'NR <= 2' | tr '\n' ' ')"
grep -q "the engine holds the profile" "$work/gpui.log" && ok=0 || ok=1
check "its engine never told it that it held the profile" $ok
[ ! -e "$data/Backups" ] && [ ! -e "$data/gpui-adopted.json" ] && ok=1 || ok=0
check "it made no copy and wrote no adoption marker" $ok "$(ls -A "$data/Backups" 2>/dev/null | tr '\n' ' ')$([ -e "$data/gpui-adopted.json" ] && echo ' marker written')"

"$harness_root/scripts/agent/ac" quit "$data" >/dev/null
gate2="$work/gate2"
ARDIA_DATA_DIR="$data" ARDIA_BACKGROUND=1 ARDIA_TEST_ENGINE_GATE="$gate2" ARDIA_TEST_ADOPT=1 RUST_LOG=info "$gpui_exe" > "$work/gpui2.log" 2>&1 &
gpui_pid=$!
deadline=$((SECONDS + 60))
until grep -q "before the engine starts" "$work/gpui2.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.2; done
grep -q "before the engine starts" "$work/gpui2.log" && ok=1 || ok=0
check "a second GPUI start made its copy and waits at the gate" $ok "$(tail -2 "$work/gpui2.log" | tr '\n' ' ' | cut -c1-200)"
"$harness_root/scripts/agent/ac" launch "$work/react-native/Ardia.app" --data "$data" --js none --no-wait >/dev/null
deadline=$((SECONDS + 90))
until [ -S "$data/Chromium/SingletonSocket" ] || [ $SECONDS -ge $deadline ]; do sleep 0.5; done
second_holder="$(readlink "$data/Chromium/SingletonLock" 2>/dev/null || true)"
printf '{"writtenBy":"react-native","after":"the GPUI check"}' > "$data/late-react-native.json"
"$harness_root/scripts/agent/ac" quit "$data" >/dev/null
python3 -I -u - "$work/requests.log" > "$work/server.port" 2>"$work/server.err" <<'PY' &
import http.server, sys
log = open(sys.argv[1], "a", buffering=1)
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        log.write(self.path + "\n")
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<!doctype html><title>late</title>late")
    def log_message(self, *args):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
print(server.server_port, flush=True)
server.serve_forever()
PY
server=$!
for _ in $(seq 1 50); do [ -s "$work/server.port" ] && break; sleep 0.1; done
late_url="http://127.0.0.1:$(head -1 "$work/server.port")/late-session-tab"
python3 -I - "$data/session.json" "$late_url" <<'PY'
import json, sys, time
path, url = sys.argv[1:3]
doc = json.load(open(path))
window = doc["windows"][0]
profile = window.get("profileId", "default")
now = int(time.time() * 1000)
doc["tabs"].append({"id": "late-session-tab", "windowId": window["id"], "profileId": profile, "url": url, "title": "late", "page": {"kind": "idle"}, "createdAt": now, "lastActiveAt": now})
window["tabIds"].append("late-session-tab")
window.setdefault("activeTabIds", {})[profile] = "late-session-tab"
json.dump(doc, open(path, "w"))
PY
deadline=$((SECONDS + 60))
until [ ! -L "$data/Chromium/SingletonLock" ] || [ $SECONDS -ge $deadline ]; do sleep 0.2; done
check "the React Native app held the folder, wrote after the GPUI copy and quit" "$([ -n "$second_holder" ] && [ "$second_holder" != "$holder" ] && [ ! -L "$data/Chromium/SingletonLock" ] && echo 1 || echo 0)" "${second_holder:-never held it}"
touch "$gate2"
deadline=$((SECONDS + 90))
until grep -q "session from" "$work/gpui2.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.2; done
first_line() { grep -n "$1" "$work/gpui2.log" 2>/dev/null | awk 'NR == 1' | cut -d: -f1 || true; }
owned_line="$(first_line "the engine holds the profile")"
kept_line="$(first_line "React Native documents in")"
session_line="$(first_line "session from")"
[ -n "$owned_line" ] && [ -n "$kept_line" ] && [ -n "$session_line" ] && [ "$owned_line" -lt "$kept_line" ] && [ "$kept_line" -lt "$session_line" ] && ok=1 || ok=0
check "once its engine held the profile, it snapshotted the documents, then opened the session" $ok "held at line ${owned_line:-none}, copy ${kept_line:-none}, session ${session_line:-none}"
backup="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["backup"])' "$data/gpui-adopted.json" 2>/dev/null || true)"
cmp -s "$data/late-react-native.json" "$data/${backup:-none}/late-react-native.json" && ok=1 || ok=0
check "the committed copy holds what the React Native app wrote last" $ok "${backup:-no marker}"
deadline=$((SECONDS + 60))
until grep -q "^/late-session-tab" "$work/requests.log" 2>/dev/null || [ $SECONDS -ge $deadline ]; do sleep 0.5; done
grep -q "^/late-session-tab" "$work/requests.log" 2>/dev/null && ok=1 || ok=0
check "the running GPUI app shows the React Native app's late session change (its new tab's page loaded)" $ok
quit_pid "$gpui_pid"
gpui_pid=""
grep -q "late-session-tab" "$data/session.json" && ok=1 || ok=0
check "after the GPUI app quits, the session on disk still holds that change" $ok

rm -rf "$data/Backups" "$data/gpui-adopted.json"
printf 'a file where the backups folder goes' > "$data/Backups"
ARDIA_DATA_DIR="$data" ARDIA_BACKGROUND=1 ARDIA_TEST_ADOPT=1 RUST_LOG=info "$gpui_exe" > "$work/gpui3.log" 2>&1 &
gpui_pid=$!
deadline=$((SECONDS + 90))
until ! kill -0 "$gpui_pid" 2>/dev/null || [ $SECONDS -ge $deadline ]; do sleep 0.2; done
if kill -0 "$gpui_pid" 2>/dev/null; then
  code="still running after 90 s"
else
  wait "$gpui_pid" && code=0 || code=$?
  gpui_pid=""
fi
check "a snapshot that can't be made ends the start at the profile hook with exit 4, not a crash" "$([ "$code" = 4 ] && echo 1 || echo 0)" "exit $code"
grep -q "couldn't keep a copy" "$work/gpui3.log" && ! grep -q "session from" "$work/gpui3.log" && ok=1 || ok=0
check "it said why and never opened the session" $ok "$(grep -E "couldn't keep|session from" "$work/gpui3.log" | awk 'NR <= 2' | cut -c1-160 | tr '\n' ' ')"
left=""
for entry in SingletonLock SingletonSocket SingletonCookie; do
  if [ -e "$data/Chromium/$entry" ] || [ -L "$data/Chromium/$entry" ]; then left="$left $entry"; fi
done
check "it released the profile's singleton: no lock, socket or cookie left" "$([ -z "$left" ] && echo 1 || echo 0)" "${left:-none left}"
lock=""
rm -f "$data/Backups"
"$harness_root/scripts/agent/ac" launch "$work/react-native/Ardia.app" --data "$data" --js none --no-wait >/dev/null
deadline=$((SECONDS + 90))
until [ -S "$data/Chromium/SingletonSocket" ] || [ $SECONDS -ge $deadline ]; do sleep 0.5; done
third_holder="$(readlink "$data/Chromium/SingletonLock" 2>/dev/null || true)"
check "the React Native app can take the profile afterwards" "$([ -n "$third_holder" ] && [ "$third_holder" != "$lock" ] && echo 1 || echo 0)" "${third_holder:-never held it}"
"$harness_root/scripts/agent/ac" quit "$data" >/dev/null 2>&1 || true

owned_files() {
  (
    cd "$data" || exit 1
    find . -maxdepth 1 -type f -name '*.json' -exec shasum -a 256 {} + 2>/dev/null
    [ -d sync ] && find sync -type f -exec shasum -a 256 {} + 2>/dev/null
  ) | LC_ALL=C sort
}
ARDIA_DATA_DIR="$data" ARDIA_BACKGROUND=1 ARDIA_TEST_ADOPT=1 RUST_LOG=info "$gpui_exe" > "$work/gpui4.log" 2>&1 &
gpui_pid=$!
deadline=$((SECONDS + 90))
started="control socket at|the control socket isn't available"
until grep -qE "$started" "$work/gpui4.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.2; done
grep -qE "$started" "$work/gpui4.log" && ok=1 || ok=0
check "a GPUI start on the folder came up with its engine running" $ok "$(tail -1 "$work/gpui4.log" | cut -c1-160)"
kill -TERM "$gpui_pid" 2>/dev/null || true
deadline=$((SECONDS + 30))
until grep -qE "the session is ending: the profile writers are drained|still running at the drain's deadline" "$work/gpui4.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.05; done
at_drain="$(owned_files)"
deadline=$((SECONDS + 30))
until ! kill -0 "$gpui_pid" 2>/dev/null || [ $SECONDS -ge $deadline ]; do sleep 0.1; done
if kill -0 "$gpui_pid" 2>/dev/null; then
  code="still running 30 s after SIGTERM"
else
  wait "$gpui_pid" && code=0 || code=$?
  gpui_pid=""
fi
after_exit="$(owned_files)"
grep -q "the session is ending: the profile writers are drained" "$work/gpui4.log" && ok=1 || ok=0
check "SIGTERM (logout, reboot) ran the GPUI app's session-end drain" $ok "exit $code; $(grep -E "session is ending|drain's deadline" "$work/gpui4.log" | awk 'NR == 1' | cut -c1-140)"
[ -n "$at_drain" ] && [ "$at_drain" = "$after_exit" ] && ok=1 || ok=0
check "nothing the GPUI app owns in the folder changed after its drain" $ok "$(diff <(printf '%s\n' "$at_drain") <(printf '%s\n' "$after_exit") | sed -n 's/^[<>] [0-9a-f]* *//p' | sort -u | tr '\n' ' ')"
stale="$(readlink "$data/Chromium/SingletonLock" 2>/dev/null || true)"
ARDIA_DATA_DIR="$data" ARDIA_BACKGROUND=1 RUST_LOG=info "$gpui_exe" > "$work/gpui5.log" 2>&1 &
gpui_pid=$!
deadline=$((SECONDS + 90))
until grep -q "the engine holds the profile" "$work/gpui5.log" 2>/dev/null || [ $SECONDS -ge $deadline ] || ! kill -0 "$gpui_pid" 2>/dev/null; do sleep 0.2; done
grep -q "the engine holds the profile" "$work/gpui5.log" && ok=1 || ok=0
check "the next start takes the profile despite the stale lock SIGTERM left" $ok "stale lock: ${stale:-none}"
quit_pid "$gpui_pid"
gpui_pid=""
exit $status
