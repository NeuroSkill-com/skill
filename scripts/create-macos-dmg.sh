#!/usr/bin/env bash
# ── Create a macOS DMG from a pre-built .app bundle ───────────────────────
#
# Uses dmgbuild (Python, installed into a venv under target/ on first use) to
# build the DMG in one pass from an appdmg-style JSON spec: an HFS+ image laid
# out by writing its .DS_Store directly (no Finder scripting), then compressed.
#
# Usage:
#   bash scripts/create-macos-dmg.sh [target-triple]
#
# Default target: aarch64-apple-darwin (aliases: mac-neo, mac-arm64)
#
# Options (via environment variables):
#   APPLE_SIGNING_IDENTITY  — codesign identity (default: ad-hoc "-")
#   APPLE_ID                — Apple ID for notarization (optional)
#   APPLE_PASSWORD          — App-specific password for notarization
#   APPLE_TEAM_ID           — Apple Developer Team ID for notarization
#   SKIP_NOTARIZE=1         — skip notarization even if credentials are set

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
APP_SRC="$ROOT/app"

# shellcheck source=lib/resolve-target-triple.sh
source "$SCRIPT_DIR/lib/resolve-target-triple.sh"
RAW_TARGET="${1:-aarch64-apple-darwin}"
apply_target_profile_env "$RAW_TARGET"
TARGET="$(resolve_target_triple "$RAW_TARGET")"
CONF="$APP_SRC/app.json"

# ── Cleanup tracking ─────────────────────────────────────────────────────
CLEANUP_DIRS=()
cleanup() { for d in "${CLEANUP_DIRS[@]+"${CLEANUP_DIRS[@]}"}"; do rm -rf "$d"; done; }
trap cleanup EXIT

# ── Read config ───────────────────────────────────────────────────────────
PRODUCT_NAME=$(python3 -c "import json; print(json.load(open('$CONF'))['productName'])")
VERSION="$(head -n1 "$ROOT/VERSION" | tr -d '[:space:]')"

BUNDLE_DIR="$ROOT/target/$TARGET/release/bundle"
APP_DIR="$BUNDLE_DIR/macos/$PRODUCT_NAME.app"

if [[ ! -d "$APP_DIR" ]]; then
  echo "ERROR: .app bundle not found at $APP_DIR"
  echo "Run first:  bash scripts/assemble-macos-app.sh $TARGET"
  exit 1
fi

SIGN_ID="${APPLE_SIGNING_IDENTITY:--}"
ENTITLEMENTS="$APP_SRC/entitlements.plist"

echo "→ Creating DMG for $PRODUCT_NAME v$VERSION ($TARGET)"
echo "  Using config: $CONF"
echo "  Version (VERSION): $VERSION"

# ── Re-sign the .app (outer bundle only) ─────────────────────────────────
# The inner bundle (skill-tty.app) was already signed
# individually with their entitlements by assemble-macos-app.sh (inside-out).
# Using --deep here would re-sign them WITHOUT entitlements (--deep applies
# entitlements only to the outermost bundle), stripping the daemon's
# Bluetooth/networking capabilities. Sign outer only, no --deep.
echo "  Signing .app with identity: $SIGN_ID"
SIGN_ARGS=(--force --verify --verbose --sign "$SIGN_ID")
if [[ "$SIGN_ID" != "-" ]]; then
  SIGN_ARGS+=(--timestamp --options runtime)
fi
if [[ -f "$ENTITLEMENTS" ]]; then
  SIGN_ARGS+=(--entitlements "$ENTITLEMENTS")
fi
codesign "${SIGN_ARGS[@]}" "$APP_DIR"
echo "  ✓ .app signed"

# ── Ensure dmgbuild is available ──────────────────────────────────────────
DMGBUILD_VERSION="2.0.0"
DMGBUILD_VENV="${DMGBUILD_VENV:-$ROOT/target/dmgbuild-venv}"
if [[ "$("$DMGBUILD_VENV/bin/dmgbuild" --version 2>/dev/null)" != *"$DMGBUILD_VERSION"* ]]; then
  echo "  Installing dmgbuild $DMGBUILD_VERSION into $DMGBUILD_VENV …"
  rm -rf "$DMGBUILD_VENV"
  python3 -m venv "$DMGBUILD_VENV"
  "$DMGBUILD_VENV/bin/pip" install --quiet --disable-pip-version-check "dmgbuild==$DMGBUILD_VERSION"
fi

# Clean up any existing DMG files to avoid using cached versions.
# (DMG_DIR is defined later; clean the known path directly.)
rm -rf "$BUNDLE_DIR/dmg" 2>/dev/null || true

# ── Prepare staging area ─────────────────────────────────────────────────
STAGE="$(mktemp -d)"; CLEANUP_DIRS+=("$STAGE")

# Clean up any existing cached files that might have old versions
rm -rf "$BUNDLE_DIR/dmg"/VolumeIcon.* "$BUNDLE_DIR/dmg"/background*.png 2>/dev/null || true

# ── Generate background image (logo + version, scripts/lib/dmg_art.py) ────
ICON_PNG="$APP_SRC/icons/icon.png"
BG_1X="$STAGE/background.png"
BG_2X="$STAGE/background@2x.png"
HAS_BG=false

APPEARANCE=$(defaults read -g AppleInterfaceStyle 2>/dev/null || echo "Light")

if [[ -f "$ICON_PNG" ]]; then
  python3 "$SCRIPT_DIR/lib/dmg_art.py" background "$ICON_PNG" "$VERSION" "$PRODUCT_NAME" "$STAGE" "$APPEARANCE" \
    && HAS_BG=true || echo "  ⊘ background not generated (Pillow missing?) — plain background"
fi

# ── Generate volume icon with version badge ───────────────────────────────
# The app icon with a "vX.Y.Z" pill badge (scripts/lib/dmg_art.py).
VOL_ICNS="$STAGE/VolumeIcon.icns"
if [[ -f "$ICON_PNG" ]]; then
  python3 "$SCRIPT_DIR/lib/dmg_art.py" volume-icon "$ICON_PNG" "$VERSION" "$VOL_ICNS" || true
fi

# Fall back to plain icon.icns if badge generation failed
if [[ ! -f "$VOL_ICNS" ]]; then
  VOL_ICNS="$APP_SRC/icons/icon.icns"
fi

# ── Notarize + staple the .app, BEFORE it goes into the DMG ───────────────
# Order matters and used to be wrong. Stapling the .app after the DMG tool has
# already copied it in leaves the *inside* of the DMG unstapled: the shipped
# 0.1.0-rc.3 DMG validated fine itself, while `stapler validate` on the app it
# contained said "does not have a ticket stapled to it". Gatekeeper still
# admitted it by looking the notarization up online, so this only bites a first
# launch on a machine with no network — but that is a real install, and the
# ticket costs one extra submission to avoid.
#
# notarytool takes an archive, not a bundle directory, so the .app is zipped
# with `ditto` (which preserves the bundle's symlinks and xattrs; `zip` does
# not) purely to have something submittable. The DMG built below then contains
# an already-stapled .app, and the DMG gets its own ticket further down.
NOTARIZE_READY=0
if [[ "${SKIP_NOTARIZE:-0}" != "1" ]] \
   && [[ -n "${APPLE_ID:-}" ]] \
   && [[ -n "${APPLE_PASSWORD:-}" ]] \
   && [[ -n "${APPLE_TEAM_ID:-}" ]]; then
  NOTARIZE_READY=1
fi

# Submits $1 and waits for Apple's verdict; anything but Accepted prints
# Apple's log and fails (notarytool itself exits 0 for a rejection).
notarize() {
  local result id status
  result="$(mktemp)"
  xcrun notarytool submit "$1" \
    --apple-id  "$APPLE_ID" \
    --password  "$APPLE_PASSWORD" \
    --team-id   "$APPLE_TEAM_ID" \
    --wait --timeout 1800 --output-format json | tee "$result"
  echo
  status="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["status"])' "$result")"
  if [[ "$status" != "Accepted" ]]; then
    id="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$result")"
    xcrun notarytool log "$id" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" || true
    echo "ERROR: notarization of $(basename "$1"): $status" >&2
    exit 1
  fi
}

# Staples $1's ticket; Apple's ticket server can lag the verdict a minute.
staple() {
  local i
  for i in 1 2 3 4 5; do
    xcrun stapler staple "$1" && break
    [[ $i -eq 5 ]] && { echo "ERROR: no ticket to staple to $1" >&2; exit 1; }
    echo "  ticket not available yet (attempt $i), retrying in 30 s"
    sleep 30
  done
  xcrun stapler validate "$1"
}

if [[ "$NOTARIZE_READY" == "1" ]]; then
  APP_ZIP="$(mktemp -d)/$PRODUCT_NAME.zip"
  echo "  Submitting .app for notarization …"
  ditto -c -k --keepParent "$APP_DIR" "$APP_ZIP"
  notarize "$APP_ZIP"
  rm -f "$APP_ZIP"
  staple "$APP_DIR"
  echo "  ✓ .app notarized and stapled"
fi

# ── Prepare output directory ──────────────────────────────────────────────
DMG_DIR="$BUNDLE_DIR/dmg"
mkdir -p "$DMG_DIR"
ARCH=$(echo "$TARGET" | cut -d- -f1)
DMG_FILENAME="NeuroSkill_${VERSION}_${ARCH}.dmg"
DMG_OUT="$DMG_DIR/$DMG_FILENAME"
rm -f "$DMG_OUT"

# ── Build the DMG spec + run dmgbuild ────────────────────────────────────
# An appdmg-format spec (dmgbuild reads it as is) from scripts/lib/dmg_layout.py,
# which the Linux build lays its .DS_Store out from too: window, icon positions,
# volume icon, background (dmgbuild picks up background@2x.png beside it for
# Retina), the docs beside the app.
SPEC="$STAGE/dmg-spec.json"
python3 "$SCRIPT_DIR/lib/dmg_layout.py" spec "$SPEC" "$APP_DIR" "$VOL_ICNS" "$BG_1X" "$STAGE/bg_color.txt" "$ROOT"

# A busy volume can refuse to detach for a moment; dmgbuild retries that, and
# a failed run is tried again from scratch.
for attempt in 1 2 3; do
  rm -f "$DMG_OUT"
  if "$DMGBUILD_VENV/bin/dmgbuild" --detach-retries 10 -s "$SPEC" "NeuroSkill" "$DMG_OUT"; then
    echo "  ✓ DMG created via dmgbuild$([[ $attempt -gt 1 ]] && echo " (attempt $attempt)")"
    break
  fi
  if [[ $attempt -eq 3 ]]; then
    echo "  ✖ dmgbuild failed 3 times" >&2
    exit 1
  fi
  echo "  ⚠ dmgbuild failed on attempt $attempt, retrying …"
  sleep 2
done

if [[ ! -f "$DMG_OUT" ]]; then
  echo "ERROR: dmgbuild did not produce a DMG at $DMG_OUT"
  exit 1
fi

# Verify the version in generated files
echo "  Verifying version in generated files:"
echo "    Expected version: $VERSION"
if [[ -f "$BG_2X" ]]; then
  echo "    Background image: $BG_2X"
fi
if [[ -f "$VOL_ICNS" ]]; then
  echo "    Volume icon: $VOL_ICNS"
fi

# ── Sign the DMG ──────────────────────────────────────────────────────────
if [[ "$SIGN_ID" != "-" ]]; then
  codesign --force --timestamp --sign "$SIGN_ID" "$DMG_OUT"
  echo "  ✓ DMG signed"
else
  codesign --force --sign - "$DMG_OUT"
  echo "  ✓ DMG ad-hoc signed"
fi

# ── Notarize the DMG ─────────────────────────────────────────────────────
# The .app inside it is already notarized and stapled (above); this ticket is
# for the disk image itself, which is what the user actually downloads. Both
# are needed: the DMG's ticket clears the download, the .app's ticket travels
# with it to /Applications.
if [[ "$NOTARIZE_READY" == "1" ]]; then
  echo "  Submitting DMG to Apple for notarization …"
  notarize "$DMG_OUT"
  staple "$DMG_OUT"
  echo "  ✓ DMG notarized and stapled"
else
  echo "  ⊘ Skipping notarization (set APPLE_ID, APPLE_PASSWORD, APPLE_TEAM_ID to enable)"
fi

# ── Summary ───────────────────────────────────────────────────────────────
DMG_SIZE=$(du -sh "$DMG_OUT" | cut -f1)
echo ""
echo "✓ $DMG_OUT ($DMG_SIZE)"
echo ""
echo "Contents:"
echo "  • $PRODUCT_NAME.app"
echo "  • Applications → /Applications"
[[ -f "$ROOT/README.md" ]]    && echo "  • README.md"
[[ -f "$ROOT/CHANGELOG.md" ]] && echo "  • CHANGELOG.md"
[[ -f "$ROOT/LICENSE" ]]      && echo "  • LICENSE"
echo "  • Volume icon"
$HAS_BG && echo "  • Background (logo + v$VERSION, Retina @2x)"
echo ""
echo "To open:    open '$DMG_OUT'"
echo "To install: drag $PRODUCT_NAME to Applications"
