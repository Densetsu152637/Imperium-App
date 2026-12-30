#!/usr/bin/env bash
# android-e2e.sh <e2e-apk> <harness> <out-dir>: the app on the running emulator pairs with the test
# harness on this machine over pinned TLS and approves the request it queued. The exit status is the
# harness's: 0 only when the approval was answered with yes through its phone listener. The APK is a
# debug build with the `e2e` feature, which pairs from a file this script puts in its private folder.
# With IMPERIUM_E2E_PET_FOLDER set to a folder of pets, the harness then celebrates and this script
# taps the card: the harness log must hold the pat with the paired device's id.
# Run by the phone workflow's android-e2e job, never needed on a development machine.
set -uo pipefail
apk="$1"
harness="$2"
out="$3"
app_id=io.github.densetsu152637.imperium.phone
uri_name=imperium-phone-e2e-uri
port=9443
mkdir -p "$out"
uri=$(mktemp -d)/pairing-uri
adb wait-for-device
adb install -r "$apk" || exit 1
# Granted here so that no permission dialog stands in the way of the notification step.
adb shell pm grant "$app_id" android.permission.POST_NOTIFICATIONS
adb logcat -c
# The emulator reaches this machine's loopback address as 10.0.2.2. The URI holds the one-time code,
# so it stays out of the log.
"$harness" --bind "127.0.0.1:$port" --host 10.0.2.2 --uri-file "$uri" --timeout 110 --second-approval 20 \
  ${IMPERIUM_E2E_PET_FOLDER:+--pet-folder "$IMPERIUM_E2E_PET_FOLDER"} \
  > /dev/null 2> "$out/harness.txt" &
harness_pid=$!
for _ in $(seq 1 60); do
  [[ -s "$uri" ]] && break
  kill -0 "$harness_pid" 2> /dev/null || break
  sleep 1
done
if [[ ! -s "$uri" ]]; then
  echo "the harness gave no pairing URI:"
  cat "$out/harness.txt"
  kill "$harness_pid" 2> /dev/null
  exit 1
fi
# One argument string, so the device's shell parses it and not this one.
if ! adb shell "run-as $app_id sh -c 'umask 077; cat > $uri_name'" < "$uri"; then
  echo "the pairing URI could not be handed to the app"
  kill "$harness_pid" 2> /dev/null
  exit 1
fi
rm -f "$uri"
adb shell monkey -p "$app_id" -c android.intent.category.LAUNCHER 1
# Waits up to $1 seconds for the command after it to succeed.
wait_for() {
  local left=$1
  shift
  until "$@"; do
    ((left-- > 0)) || return 1
    sleep 1
  done
}
# The ids of the app's posted notifications, one per line.
posted() {
  adb shell dumpsys notification --noredact |
    grep -oE "NotificationRecord\(0x[0-9a-f]+: pkg=$app_id user=[^ ]+ id=-?[0-9]+" |
    grep -oE 'id=-?[0-9]+' | sort -u
}
posted_at_least() { [[ $(posted | wc -l) -ge $1 ]]; }
answered() { grep -qE 'imperium-phone-harness: (approved|denied|timed out)' "$out/harness.txt"; }
second_queued() { grep -q 'second approval queued' "$out/harness.txt"; }

notified=0
wait_for 120 answered
grep -q 'imperium-phone-harness: approved' "$out/harness.txt"
status=$?
# Consume the whole log under pipefail so a match cannot cause an adb SIGPIPE.
pet_shown() { adb logcat -d | grep -F 'IMPERIUM_PHONE_E2E pet: celebrating bounds=' > /dev/null; }
patted() { grep -q 'pet.interact from a paired phone' "$out/harness.txt"; }

# Prefer absolute screen coordinates. Keep the hierarchy and unrelated logs out of artifacts.
pet_target() {
  local dump report now
  dump=$(adb shell uiautomator dump /sdcard/window.xml) || return 1
  [[ "$dump" == *"dumped to:"* ]] || return 1
  report=$(adb logcat -d -v epoch |
    awk '/IMPERIUM_PHONE_E2E pet: celebrating bounds=/ { last = $1 " " $NF } END { print last }')
  now=$(adb shell date +%s) || return 1
  adb exec-out cat /sdcard/window.xml | python3 -c '
import re
import sys
import xml.etree.ElementTree as ET

package, report, now = sys.argv[1:]
root = ET.parse(sys.stdin).getroot()
nodes = [node for node in root.iter("node") if node.get("package") == package]
buttons = [node for node in nodes if "Pat" in (node.get("text"), node.get("content-desc"))]
if buttons:
    targets = [node for node in buttons if node.get("enabled") == node.get("clickable") == "true"]
else:
    targets = [node for node in nodes if node.get("class") == "android.webkit.WebView"]
if len(targets) != 1:
    sys.exit("No unique enabled Pat button or fallback WebView")
box = targets[0].get("bounds", "")
match = re.fullmatch(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", box)
if not match:
    sys.exit("Missing or malformed screen bounds")
left, top, right, bottom = map(int, match.groups())
if right <= left or bottom <= top:
    sys.exit("Empty screen bounds")
print("Pat" if buttons else "WebView", box, file=sys.stderr)
if not buttons:
    # PetCard reports physical pixels. Only add the WebView origin, never scale again.
    match = re.fullmatch(r"(\d+(?:\.\d+)?) bounds=(\d+),(\d+),(\d+),(\d+)", report.strip())
    if not match or not -1 < int(now) - float(match[1]) <= 10:
        sys.exit("No recent celebrating button bounds")
    x, y, width, height = map(int, match.groups()[1:])
    if not width or not height or left + x + width > right or top + y + height > bottom:
        sys.exit("Pat bounds are empty or outside the WebView")
    print("Pat relative bounds", x, y, width, height, file=sys.stderr)
    left, top = left + x, top + y
    right, bottom = left + width, top + height
print((left + right) // 2, (top + bottom) // 2)
' "$app_id" "$report" "$now"
}

if [[ $status -eq 0 && -n ${IMPERIUM_E2E_PET_FOLDER:-} ]]; then
  if wait_for 60 pet_shown; then
    # Retry only observation. A delayed acknowledgement must never cause a second tap.
    for attempt in 1 2 3; do
      if target=$(pet_target); then
        read -r tap_x tap_y <<< "$target"
        adb exec-out screencap -p > "$out/before-pat.png" || echo "Pat screenshot unavailable"
        adb shell input tap "$tap_x" "$tap_y"
        echo "Pat tap at $tap_x,$tap_y: adb status $?"
        break
      fi
      echo "Pat target unavailable on attempt $attempt"
    done
  fi
  if ! wait_for 30 patted; then
    echo "the pet step failed"
    status=5
  fi
fi
if [[ $status -eq 0 ]]; then
  # The first request, seen with the app in the foreground.
  wait_for 45 posted_at_least 1 || notified=1
  # The app's process goes, so only the job can tell of the second request.
  adb shell input keyevent HOME
  sleep 2
  adb shell am kill "$app_id"
  wait_for 40 second_queued || notified=1
  # 1501 is the job's id (BackgroundCheck.kt).
  adb shell cmd jobscheduler run -f "$app_id" 1501 || notified=1
  wait_for 60 posted_at_least 2 || notified=1
  # A notification holds the computer's name and a fixed sentence, never the request's text.
  if adb shell dumpsys notification --noredact | grep -q 'phone harness asks'; then
    notified=1
  fi
  if [[ $notified -ne 0 ]]; then
    echo "the notification step failed"
    status=4
  fi
fi
kill "$harness_pid" 2> /dev/null
wait "$harness_pid" 2> /dev/null
adb logcat -d > "$out/logcat.txt" || true
adb exec-out screencap -p > "$out/screen.png" || true
cat "$out/harness.txt"
grep IMPERIUM_PHONE "$out/logcat.txt" | tail -5
if [[ $status -ne 0 ]]; then
  echo "the harness ended with $status (1 denied, 2 timed out, 3 failed); the end of logcat:"
  grep -E 'ImperiumPhone|AndroidRuntime|FATAL|Tauri|chromium' "$out/logcat.txt" | tail -60
fi
exit $status
