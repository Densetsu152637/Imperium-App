#!/usr/bin/env bash
# Run the CLI setup journey on macOS. The hosted Bundle check passes the unsigned DMG.
set -euo pipefail

fail() {
  printf '%s\n' "$*" >&2
  exit 1
}

write_test_cli() {
  local path="$1" version="$2"
  cat > "$path" <<SCRIPT
#!/bin/sh
case "\$1" in
  --version) printf '%s\n' 'imperium $version' ;;
  --check-forwarding)
    [ "\$#" -eq 2 ] && [ "\$2" = 'argument with spaces' ] || exit 1
    exit 37
    ;;
  *) exit 2 ;;
esac
SCRIPT
  chmod +x "$path"
}

make_fixture_app() {
  local contents="$1/Contents"
  local source=apps/desktop/src-tauri/macos
  mkdir -p "$contents/MacOS" "$contents/Resources/cli/bin"
  cp -p "$source/cli-path.pl" "$contents/Resources/cli/cli-path.pl"
  cp -p "$source/imperium" "$contents/Resources/cli/bin/imperium"
  write_test_cli "$contents/MacOS/imperium" "$2"
  cp -p "$contents/MacOS/imperium" "$contents/MacOS/imperium-core"
}

clean_env() {
  env -i HOME="$test_home" ZDOTDIR="$test_zdotdir" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    IMPERIUM_HOME="$fixture/imperium data" MACOS_CLI_TEST_BIN="${launcher%/*}" TERM=dumb "$@"
}

login_zsh() {
  clean_env /bin/zsh -ilc "$1"
}

login_bash() {
  clean_env /bin/bash -ilc "$1"
}

assert_missing() {
  if "$1" 'command -v imperium'; then
    fail 'imperium unexpectedly resolved in a fresh login shell'
  fi
}

approve() {
  printf 'y\n' | clean_env /usr/bin/perl "$helper" "$@"
}

detach_fixture_image() {
  [[ -n "$mount_point" && -d "$mount_point" ]] || return 0
  local current_device
  current_device=$(stat -f '%d' "$mount_point") || return 1
  [[ $current_device != "$fixture_device" ]] || return 0
  /usr/bin/hdiutil detach "$mount_point" || /usr/bin/hdiutil detach -force "$mount_point"
}

cleanup() {
  local status="$1"
  trap - EXIT
  if ! detach_fixture_image; then
    fail "Could not detach the test image at $mount_point"
  fi
  rm -rf -- "$fixture"
  exit "$status"
}

copy_app_from_image() {
  local image="$1"
  local output
  fixture_device=$(stat -f '%d' "$fixture")
  mount_point="$fixture/Installer image"
  mkdir "$mount_point"
  /usr/bin/hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount_point" "$image"

  local mounted_app="$mount_point/Imperium.app"
  local mounted_helper="$mounted_app/Contents/Resources/cli/cli-path.pl"
  printf '%s\n' '# existing login profile' > "$profile"
  cp -p "$profile" "$fixture/before-mounted-setup"
  if output=$(printf 'y\n' | clean_env /usr/bin/perl "$mounted_helper" install "$profile" 2>&1); then
    fail 'Install CLI accepted an app on its mounted disk image'
  fi
  [[ $output == *'Copy Imperium.app from the disk image to its installed location first.'* ]] \
    || fail "Unexpected mounted-image refusal: $output"
  cmp "$fixture/before-mounted-setup" "$profile"
  printf '%s\n' 'The mounted DMG refused CLI setup and preserved the temporary profile.'

  /usr/bin/ditto "$mounted_app" "$app"
  detach_fixture_image
}

if [[ $# -ne 0 ]]; then
  [[ $# -eq 1 && -f "$1" && $1 == *.dmg ]] || fail 'Expected exactly one built macOS DMG'
  [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] \
    || fail 'The mounted DMG check requires a GitHub-hosted runner'
fi

fixture=$(mktemp -d)
mount_point=
fixture_device=
trap 'cleanup "$?"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
fixture=$(cd "$fixture" && pwd -P)
test_home="$fixture/CLI user"
test_zdotdir="$test_home/custom ZDOTDIR"
app="$fixture/Installed app's [folder]/Imperium.app"
replacement="$fixture/Replacement.app"
contents="$app/Contents"
helper="$contents/Resources/cli/cli-path.pl"
launcher="$contents/Resources/cli/bin/imperium"
profile="$test_zdotdir/.zlogin"
mkdir -p "$test_zdotdir" "$test_home/prior bin" "$test_home/Library" "$(dirname "$app")"

if [[ $# -eq 1 ]]; then
  copy_app_from_image "$1"
else
  make_fixture_app "$app" 0.0.1
fi
[[ -f "$helper" && -x "$launcher" ]] || fail 'the app is missing the helper or executable launcher'
expected_version=$(clean_env "$contents/MacOS/imperium" --version)

# Use a profile that has no trailing newline and that inserts a pre-existing PATH entry.
printf '%s' 'export PATH="$HOME/prior bin:$PATH"' > "$profile"
chmod 640 "$profile"
xattr -w io.imperium.fixture original "$profile"
cp -p "$profile" "$fixture/original-profile"
before_path=$(login_zsh 'printf "%s" "$PATH"')
assert_missing login_zsh
printf 'no\n' | clean_env /usr/bin/perl "$helper" install "$profile"
cmp "$fixture/original-profile" "$profile"

approve install "$profile"
[[ $(login_zsh 'command -v imperium') == "$launcher" ]] || fail 'zsh resolved another CLI'
[[ $(login_zsh 'imperium --version') == "$expected_version" ]] || fail 'CLI version differs from bundle'
[[ $(login_zsh 'printf "%s" "$PATH"') == "$before_path:${launcher%/*}" ]] || fail 'PATH order or count changed'
[[ $(stat -f '%Lp' "$profile") == 640 ]] || fail 'profile mode changed'
[[ $(xattr -p io.imperium.fixture "$profile") == original ]] || fail 'profile xattr changed'
cp -p "$profile" "$fixture/installed-profile"
approve install "$profile"
cmp "$fixture/installed-profile" "$profile"

# A pre-existing executable keeps precedence, and its report identifies the existing command.
write_test_cli "$test_home/prior bin/imperium" existing
earlier=$(printf 'y\n' | clean_env /bin/sh -c 'PATH="$HOME/prior bin:$PATH"; export PATH; exec "$@"' \
  sh /usr/bin/perl "$helper" install "$profile")
[[ $earlier == *"$test_home/prior bin/imperium first"* ]] || fail 'existing CLI was not reported'
[[ $(login_zsh 'imperium --version') == 'imperium existing' ]] || fail 'changed executable precedence'
rm "$test_home/prior bin/imperium"

# In the built bundle, autostart enable finds the real daemon beside the real CLI. This only
# writes a plist under the isolated HOME, which we check and then remove.
if [[ $# -eq 1 ]]; then
  login_zsh 'imperium daemon autostart enable'
  plist="$test_home/Library/LaunchAgents/ai.imperium.daemon.plist"
  daemon=$(/usr/libexec/PlistBuddy -c 'Print :ProgramArguments:0' "$plist")
  [[ $daemon == "$contents/MacOS/imperium-core" ]] || fail "unexpected daemon location: $daemon"
  login_zsh 'imperium daemon autostart disable'
  [[ ! -e "$plist" ]] || fail 'temporary autostart plist remained'
fi

# Simulate replacement at the same installed path with a distinct version. During the gap the
# old profile entry is inert, then the next login shell sees the replacement.
mv "$app" "$fixture/Previous.app"
assert_missing login_zsh
[[ $(login_zsh 'printf "%s" "$PATH"') == "$before_path" ]] || fail 'absent app left a PATH entry'
make_fixture_app "$replacement" 8.7.6
mv "$replacement" "$app"
[[ $(login_zsh 'command -v imperium') == "$launcher" ]] || fail 'replacement path changed'
[[ $(login_zsh 'imperium --version') == 'imperium 8.7.6' ]] || fail 'replacement CLI not used'
status=0
login_zsh 'imperium --check-forwarding "argument with spaces"' || status=$?
[[ $status -eq 37 ]] || fail 'the launcher changed the CLI arguments or exit code'
cmp "$fixture/installed-profile" "$profile"

# Keep later user edits and the original newline boundary intact when removing the owned block.
printf '%s\n' 'export CLI_FIXTURE_USER_EDIT=kept' >> "$profile"
approve remove "$profile"
printf '%s\n%s\n' 'export PATH="$HOME/prior bin:$PATH"' 'export CLI_FIXTURE_USER_EDIT=kept' \
  > "$fixture/expected-profile"
cmp "$fixture/expected-profile" "$profile"
[[ $(login_zsh 'printf "%s" "$CLI_FIXTURE_USER_EDIT"') == kept ]] || fail 'later profile edit lost'
[[ $(login_zsh 'printf "%s" "$PATH"') == "$before_path" ]] || fail 'uninstall changed original PATH'
[[ $(xattr -p io.imperium.fixture "$profile") == original ]] || fail 'uninstall dropped profile xattr'
assert_missing login_zsh
approve remove "$profile"
cmp "$fixture/expected-profile" "$profile"

# Preserve an entry already added by the user and refuse to touch an ambiguous block.
printf '%s\n' 'export PATH="$PATH:$MACOS_CLI_TEST_BIN"' > "$profile"
cp "$profile" "$fixture/caller-profile"
caller_path=$(login_zsh 'printf "%s" "$PATH"')
approve install "$profile"
[[ $(login_zsh 'printf "%s" "$PATH"') == "$caller_path" ]] || fail 'existing launcher directory duplicated'
approve remove "$profile"
cmp "$fixture/caller-profile" "$profile"
[[ $(login_zsh 'command -v imperium') == "$launcher" ]] || fail 'caller-owned PATH entry was removed'
printf '\n# >>> Imperium CLI >>>\n' >> "$profile"
cp "$profile" "$fixture/ambiguous-profile"
if approve install "$profile" || approve remove "$profile"; then
  fail 'an ambiguous profile was accepted'
fi
cmp "$fixture/ambiguous-profile" "$profile"

mv "$profile" "$fixture/profile-target"
ln -s "$fixture/profile-target" "$profile"
if approve install "$profile"; then
  fail 'a symlinked profile was accepted'
fi
[[ -L "$profile" ]] || fail 'the profile symlink was replaced'
cmp "$fixture/ambiguous-profile" "$fixture/profile-target"

# A leading return prevents the marked block from running. The helper reports the file edit,
# and the documented relocation restores resolution without changing the return.
rm "$profile"
printf '%s\n' 'export PATH="$HOME/prior bin:$PATH"' 'return 0' > "$profile"
cp "$profile" "$fixture/early-return-profile"
out=$(approve install "$profile")
[[ $out == *'Added the Imperium CLI entry'* && $out == *'command -v imperium to verify'* ]] \
  || fail 'setup must report the edit and request verification'
assert_missing login_zsh
/usr/bin/perl -e '
  local $/;
  my $bytes = <>;
  my ($prefix, $return, $block) = $bytes =~ /\A(.*?\n)(return 0\n)(.+)\z/s;
  die "invalid early-return test profile\n" unless defined $block;
  print $prefix, $block, $return;
' "$profile" > "$fixture/relocated-profile"
cat "$fixture/relocated-profile" > "$profile"
[[ $(login_zsh 'command -v imperium') == "$launcher" ]] || fail 'the relocated block was not reached'
approve install "$profile"
cmp "$fixture/relocated-profile" "$profile"
approve remove "$profile"
cmp "$fixture/early-return-profile" "$profile"
assert_missing login_zsh

# A successful setup remains removable at the exact read limit. One extra byte must be
# rejected before the helper can write anything.
large_profile="$test_home/.profile"
profile_limit=$((1024 * 1024))
block_size=$(($(wc -c < "$fixture/installed-profile") - $(wc -c < "$fixture/original-profile")))
/usr/bin/perl -e 'print "#", " " x ($ARGV[0] - 2), "\n"' "$((profile_limit - block_size))" > "$large_profile"
cp "$large_profile" "$fixture/large-profile"
approve install "$large_profile"
[[ $(wc -c < "$large_profile") -eq $profile_limit ]] || fail 'wrong profile boundary size'
approve install "$large_profile"
approve remove "$large_profile"
cmp "$fixture/large-profile" "$large_profile"
printf ' ' >> "$large_profile"
cp "$large_profile" "$fixture/over-limit-profile"
if out=$(approve install "$large_profile" 2>&1); then
  fail 'setup accepted a block that would exceed the profile limit'
fi
[[ $out == *'would put'*'over 1048576 bytes'* ]] || fail "unexpected profile limit error: $out"
cmp "$fixture/over-limit-profile" "$large_profile"

# Check the same property-list query used by the helper with synthetic mount information.
# An external volume with a similar prefix is not part of the installer image.
cat > "$fixture/mount-info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>images</key><array><dict>
    <key>system-entities</key><array>
      <dict><key>dev-entry</key><string>/dev/disk42</string></dict>
      <dict><key>mount-point</key><string>/Volumes/Installer's &amp; Data</string></dict>
    </array>
  </dict></array>
</dict>
</plist>
PLIST
for image_kind in inside outside; do
  mount="/Volumes/Installer's & Data"
  expected=true
  if [[ $image_kind == outside ]]; then
    mount="$mount Archive"
    expected=false
  fi
  query=$(clean_env /usr/bin/perl -e '
    my ($helper, $directory) = @ARGV;
    do $helper or die($@ || $!);
    print disk_image_query($directory);
  ' "$helper" "$mount/Imperium.app/Contents/Resources/cli")
  result=$(/usr/bin/xmllint --nonet --xpath "$query" "$fixture/mount-info.plist")
  [[ $result == "$expected" ]] || fail "wrong image classification for $mount: $result"
done

# Bash reads its first login profile. A new profile is removed completely when untouched.
bash_profile="$test_home/.bash_profile"
assert_missing login_bash
approve install "$bash_profile"
[[ $(login_bash 'command -v imperium') == "$launcher" ]] || fail 'Bash did not find the installed CLI'
approve remove "$bash_profile"
[[ ! -e "$bash_profile" ]] || fail 'an empty helper-created profile was left behind'
assert_missing login_bash
bash_profile="$test_home/.bash_login"
printf '%s' '# existing Bash profile' > "$bash_profile"
cp "$bash_profile" "$fixture/original-bash-profile"
approve install "$bash_profile"
[[ $(login_bash 'command -v imperium') == "$launcher" ]] || fail 'Bash did not find the fallback profile'
approve remove "$bash_profile"
cmp "$fixture/original-bash-profile" "$bash_profile"
assert_missing login_bash
printf '%s\n' 'macOS CLI PATH journey passed.'
