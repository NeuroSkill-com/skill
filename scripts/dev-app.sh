#!/usr/bin/env bash
# Run the app from this checkout as a Mac app. macOS gives the keyboard, the
# Dock and permissions (Bluetooth, calendar, location) to an app bundle with
# its usage descriptions, not to a bare target/debug/skill-app.
#
#   scripts/dev-app.sh [--home DIR] [--addr HOST:PORT]
#
# --home and --addr run it apart from the installed app (the Hugging Face
# model cache is still shared).
set -euo pipefail
cd "$(dirname "$0")/.."

env_args=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    # The models stay the real home's (HF_HOME): an empty cache under the
    # other home left the EEG encoder "not found", so nothing was embedded.
    --home) env_args+=(--env "HOME=$2" --env "HF_HOME=${HF_HOME:-$HOME/.cache/huggingface}"); shift 2 ;;
    --addr) env_args+=(--env "SKILL_DAEMON_ADDR=$2"); shift 2 ;;
    # each startup step's time into the log (main.rs `startup`)
    --trace) env_args+=(--env "SKILL_STARTUP_TRACE=1"); shift ;;
    *) echo "usage: scripts/dev-app.sh [--home DIR] [--addr HOST:PORT] [--trace]" >&2; exit 2 ;;
  esac
done

cargo build --locked -p skill-app --features apple

app="target/dev/NeuroSkill Dev.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/debug/skill-app "$app/Contents/MacOS/skill-app"
cp app/icons/icon.icns "$app/Contents/Resources/icon.icns"
plist="$app/Contents/Info.plist"
cp app/Info.plist "$plist"
set_key() { /usr/libexec/PlistBuddy -c "Add :$1 $2 $3" "$plist" >/dev/null; }
set_key CFBundleIdentifier string com.neuroskill.skill.dev
set_key CFBundleName string "NeuroSkill Dev"
set_key CFBundleExecutable string skill-app
set_key CFBundleIconFile string icon
set_key CFBundlePackageType string APPL
set_key CFBundleVersion string "$(tr -d '[:space:]' < VERSION)"
set_key CFBundleShortVersionString string "$(tr -d '[:space:]' < VERSION)"
set_key NSHighResolutionCapable bool true
# The installed app's links stay its own.
/usr/libexec/PlistBuddy -c "Delete :CFBundleURLTypes" "$plist"
# Signed by the same identity each time, or macOS takes every build for another
# app and asks for its permissions again. Without one, ad hoc.
identity="${SKILL_DEV_IDENTITY:-NeuroSkill Dev}"
if ! codesign --force --sign "$identity" "$app" 2>/dev/null; then
  echo "no signing identity \"$identity\": signed ad hoc, so macOS will ask for permissions again" >&2
  codesign --force --sign - "$app"
fi

log="target/dev/app.log"
open -n ${env_args[@]+"${env_args[@]}"} --stdout "$PWD/$log" --stderr "$PWD/$log" "$app"
echo "opened $app (log: $log)"
