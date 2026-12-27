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
pet_shown() { adb logcat -d | grep -q 'IMPERIUM_PHONE_E2E pet: celebrating bounds='; }
patted() { grep -q 'pet.interact from a paired phone' "$out/harness.txt"; }
if [[ $status -eq 0 && -n ${IMPERIUM_E2E_PET_FOLDER:-} ]]; then
  if wait_for 60 pet_shown; then
    IFS=, read -r x y width height < <(adb logcat -d | grep -o 'pet: celebrating bounds=[0-9,]*' | tail -1 | cut -d= -f2)
    # The bounds are within the web view: its place on screen is added.
    adb shell uiautomator dump /sdcard/window.xml > /dev/null
    read -r left top < <(adb shell cat /sdcard/window.xml |
      grep -oE 'class="android.webkit.WebView"[^>]*bounds="\[[0-9]+,[0-9]+\]' | head -1 |
      sed -E 's/.*\[([0-9]+),([0-9]+)\]/\1 \2/')
    adb shell input tap $((${left:-0} + x + width / 2)) $((${top:-0} + y + height / 2))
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
