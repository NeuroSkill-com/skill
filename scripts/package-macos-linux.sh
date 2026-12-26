#!/usr/bin/env bash
# ── Sign, notarize and package the macOS app as a DMG — on Linux ───────────
#
# The Linux counterpart of assemble-macos-app.sh + create-macos-dmg.sh, for
# the cross-compiled build (`cargo xtask build --zig`). Same bundle, same DMG
# layout (scripts/lib/dmg_layout.py, dmg_art.py), different tools:
#
#   codesign / notarytool / stapler → rcodesign (apple-codesign)
#   dmgbuild (hdiutil)              → mkfs.hfsplus + libdmg-hfsplus
#                                     (`hfsplus addall`, `dmg build`), the way
#                                     Firefox's macOS DMGs are built on Linux
#
# Usage:
#   bash scripts/package-macos-linux.sh [target-triple]
#
# Environment:
#   APPLE_CERTIFICATE / APPLE_CERTIFICATE_PASSWORD
#                       base64 Developer ID Application .p12 and its password
#                       (the release secrets). Or P12_FILE / P12_PASSWORD for a
#                       local file. Neither: ad-hoc signature.
#   APPLE_ASC_KEY_ID / APPLE_ASC_KEY_ISSUER_ID / APPLE_ASC_KEY_BASE64
#                       App Store Connect API key (.p8, base64) — notarizes and
#                       staples the .app, then the DMG. Absent: no notarization.
#   SKIP_NOTARIZE=1     skip notarization even with a key.
#   APPLE_TEAM_ID       team identifier for the signature (a Developer ID
#                       certificate carries it too; notarization requires it).
#   TIMESTAMP_URL       time-stamp server (rcodesign's default: Apple's);
#                       `none` for offline test runs.
#   DMG_APPEARANCE      Light (default) or Dark background.
#   PHASE               all (default) | app | dmg — for notarizing with
#                       notarytool (Apple ID + app-specific password, macOS only)
#                       between the phases, keeping notarization's order:
#                         app — assemble + sign the .app, write NeuroSkill.app.tar
#                               (a tar keeps the symlinks and modes an artifact
#                               upload would not); FOR_NOTARIZATION=1 signs it
#                               for notarization.
#                         dmg — the .app already in place (unpacked from that
#                               tar): STAPLE_APP=1 staples its notarization
#                               ticket (rcodesign fetches it, no login), then the
#                               DMG is built and signed.
#
# Tools: rcodesign, mkfs.hfsplus (hfsprogs), hfsplus + dmg (libdmg-hfsplus),
# python3 with Pillow, ds_store, mac_alias.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
APP_SRC="$ROOT/app"

# shellcheck source=lib/resolve-target-triple.sh
source "$SCRIPT_DIR/lib/resolve-target-triple.sh"
RAW_TARGET="${1:-aarch64-apple-darwin}"
apply_target_profile_env "$RAW_TARGET"
TARGET="$(resolve_target_triple "$RAW_TARGET")"

# Tools: scripts/install-macos-packaging-tools-linux.sh (prints the PATH to add).
for tool in rcodesign mkfs.hfsplus hfsplus dmg python3; do
  command -v "$tool" >/dev/null || { echo "ERROR: $tool not found" >&2; exit 1; }
done

PRODUCT_NAME=$(python3 -c "import json; print(json.load(open('$APP_SRC/app.json'))['productName'])")
VERSION="$(head -n1 "$ROOT/VERSION" | tr -d '[:space:]')"
VOLUME="NeuroSkill"
ENTITLEMENTS="$APP_SRC/entitlements.plist"
BUNDLE_DIR="$ROOT/target/$TARGET/release/bundle"
APP_DIR="$BUNDLE_DIR/macos/$PRODUCT_NAME.app"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# ── Credentials ───────────────────────────────────────────────────────────
SIGN_KEY=()
if [[ -n "${APPLE_CERTIFICATE:-}" ]]; then
  printf '%s' "$APPLE_CERTIFICATE" | base64 -d > "$WORK/cert.p12"
  printf '%s' "${APPLE_CERTIFICATE_PASSWORD:-}" > "$WORK/cert.pw"
  SIGN_KEY=(--p12-file "$WORK/cert.p12" --p12-password-file "$WORK/cert.pw")
elif [[ -n "${P12_FILE:-}" ]]; then
  printf '%s' "${P12_PASSWORD:-}" > "$WORK/cert.pw"
  SIGN_KEY=(--p12-file "$P12_FILE" --p12-password-file "$WORK/cert.pw")
fi
[[ -n "${TIMESTAMP_URL:-}" ]] && SIGN_KEY+=(--timestamp-url "$TIMESTAMP_URL")
TEAM=()
[[ -n "${APPLE_TEAM_ID:-}" && ${#SIGN_KEY[@]} -gt 0 ]] && TEAM=(--team-name "$APPLE_TEAM_ID")

NOTARIZE=0
if [[ "${SKIP_NOTARIZE:-0}" != "1" && -n "${APPLE_ASC_KEY_ID:-}" && -n "${APPLE_ASC_KEY_ISSUER_ID:-}" \
      && -n "${APPLE_ASC_KEY_BASE64:-}" ]]; then
  if [[ ${#SIGN_KEY[@]} -eq 0 ]]; then
    echo "ERROR: notarization needs a Developer ID certificate (APPLE_CERTIFICATE)" >&2
    exit 1
  fi
  printf '%s' "$APPLE_ASC_KEY_BASE64" | base64 -d > "$WORK/AuthKey.p8"
  rcodesign encode-app-store-connect-api-key -o "$WORK/asc-key.json" \
    "$APPLE_ASC_KEY_ISSUER_ID" "$APPLE_ASC_KEY_ID" "$WORK/AuthKey.p8" >/dev/null
  NOTARIZE=1
fi

PHASE="${PHASE:-all}"
case "$PHASE" in all|app|dmg) ;; *) echo "ERROR: PHASE must be all, app or dmg" >&2; exit 1 ;; esac

notarize() {
  # Uploads, waits for Apple's verdict, staples the ticket into $1.
  rcodesign notary-submit --api-key-file "$WORK/asc-key.json" --max-wait-seconds 1800 --staple "$1"
}

echo "→ Packaging $PRODUCT_NAME v$VERSION ($TARGET) on $(uname -s)"
echo "  signing: $([[ ${#SIGN_KEY[@]} -gt 0 ]] && echo "certificate" || echo "ad-hoc"), notarize: $NOTARIZE, phase: $PHASE"

if [[ "$PHASE" != "dmg" ]]; then
# ── Assemble the .app, unsigned ───────────────────────────────────────────
SKIP_CODESIGN=1 SKIP_WIDGETS=1 bash "$SCRIPT_DIR/assemble-macos-app.sh" "$TARGET" | grep -E "✓|⊘|ERROR" || true
[[ -d "$APP_DIR" ]] || { echo "ERROR: assemble produced no $APP_DIR" >&2; exit 1; }

# ── Sign the .app (nested skill-tty.app first, as rcodesign traverses) ────
# Same as assemble-macos-app.sh with codesign: hardened runtime and the app's
# entitlements on both the app and the skill-tty.app inside it.
TTY="Contents/MacOS/skill-tty.app"
SIGN_APP=("${SIGN_KEY[@]}" "${TEAM[@]}"
  --code-signature-flags runtime --code-signature-flags "$TTY:runtime"
  --entitlements-xml-file "$ENTITLEMENTS" --entitlements-xml-file "$TTY:$ENTITLEMENTS")
[[ "$NOTARIZE" == "1" || "${FOR_NOTARIZATION:-0}" == "1" ]] && SIGN_APP+=(--for-notarization)
rcodesign sign "${SIGN_APP[@]}" "$APP_DIR" > "$WORK/sign.log" 2>&1 || { cat "$WORK/sign.log" >&2; exit 1; }
rcodesign verify "$APP_DIR/Contents/MacOS/$PRODUCT_NAME" >/dev/null 2>&1
echo "  ✓ .app signed"

if [[ "$NOTARIZE" == "1" ]]; then
  echo "  Submitting .app for notarization …"
  notarize "$APP_DIR"
  echo "  ✓ .app notarized and stapled"
fi

if [[ "$PHASE" == "app" ]]; then
  tar -C "$(dirname "$APP_DIR")" -cf "$BUNDLE_DIR/$PRODUCT_NAME.app.tar" "$PRODUCT_NAME.app"
  echo ""
  echo "✓ $BUNDLE_DIR/$PRODUCT_NAME.app.tar"
  exit 0
fi
fi  # PHASE != dmg

if [[ "$PHASE" == "dmg" ]]; then
  [[ -d "$APP_DIR" ]] || { echo "ERROR: PHASE=dmg needs the signed $APP_DIR" >&2; exit 1; }
  if [[ "${STAPLE_APP:-0}" == "1" ]]; then
    # Apple's ticket server can lag a notarization verdict by a minute.
    for attempt in 1 2 3 4 5; do
      rcodesign staple "$APP_DIR" > "$WORK/staple.log" 2>&1 && break
      [[ $attempt -eq 5 ]] && { cat "$WORK/staple.log" >&2; exit 1; }
      echo "  ticket not available yet (attempt $attempt), retrying in 30 s"
      sleep 30
    done
    echo "  ✓ .app notarization ticket stapled"
  fi
fi

# ── Stage the volume ──────────────────────────────────────────────────────
STAGE="$WORK/stage"
mkdir -p "$STAGE"
cp -a "$APP_DIR" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
for doc in README.md LICENSE CHANGELOG.md; do
  [[ -f "$ROOT/$doc" ]] && cp "$ROOT/$doc" "$STAGE/"
done
ICON_PNG="$APP_SRC/icons/icon.png"
if [[ -f "$ICON_PNG" ]]; then
  python3 "$SCRIPT_DIR/lib/dmg_art.py" background "$ICON_PNG" "$VERSION" "$PRODUCT_NAME" "$WORK" "${DMG_APPEARANCE:-Light}"
  python3 "$SCRIPT_DIR/lib/dmg_art.py" background-tiff "$WORK" "$STAGE/.background.tiff"
  python3 "$SCRIPT_DIR/lib/dmg_art.py" volume-icon "$ICON_PNG" "$VERSION" "$STAGE/.VolumeIcon.icns"
elif [[ -f "$APP_SRC/icons/icon.icns" ]]; then
  cp "$APP_SRC/icons/icon.icns" "$STAGE/.VolumeIcon.icns"
fi

# ── HFS+ image → compressed DMG ───────────────────────────────────────────
# Sized to the content plus room for the catalog and allocation bitmap.
HFS="$WORK/volume.hfs"
MB=$(( $(du -sm "$STAGE" | cut -f1) * 11 / 10 + 32 ))
truncate -s "${MB}M" "$HFS"
mkfs.hfsplus -v "$VOLUME" "$HFS" >/dev/null
# The .DS_Store's background alias names the volume by its creation date:
# HFS+ volume header (offset 1024) createDate, big-endian at +16.
CREATED=$(python3 -c "import struct,sys; f=open(sys.argv[1],'rb'); f.seek(1040); print(struct.unpack('>I', f.read(4))[0])" "$HFS")
python3 "$SCRIPT_DIR/lib/dmg_layout.py" ds-store "$STAGE" "$VOLUME" "$CREATED"
# clone_link: copy the Applications symlink as a link (the default follows it).
hfsplus --symlinks clone_link "$HFS" addall "$STAGE" >/dev/null
# Finder shows .VolumeIcon.icns only with the root's custom-icon flag set.
[[ -f "$STAGE/.VolumeIcon.icns" ]] && hfsplus "$HFS" attr / C >/dev/null

DMG_DIR="$BUNDLE_DIR/dmg"
mkdir -p "$DMG_DIR"
ARCH="${TARGET%%-*}"
DMG_OUT="$DMG_DIR/NeuroSkill_${VERSION}_${ARCH}.dmg"
rm -f "$DMG_OUT"
dmg build "$HFS" "$DMG_OUT" >/dev/null
echo "  ✓ DMG built ($(du -h "$DMG_OUT" | cut -f1), UDZO)"

# ── Sign + notarize the DMG ───────────────────────────────────────────────
rcodesign sign "${SIGN_KEY[@]}" "${TEAM[@]}" "$DMG_OUT" > "$WORK/sign-dmg.log" 2>&1 || { cat "$WORK/sign-dmg.log" >&2; exit 1; }
echo "  ✓ DMG signed"
if [[ "$NOTARIZE" == "1" ]]; then
  echo "  Submitting DMG for notarization …"
  notarize "$DMG_OUT"
  echo "  ✓ DMG notarized and stapled"
else
  echo "  ⊘ not notarized here (no APPLE_ASC_KEY_*, or SKIP_NOTARIZE=1)"
fi

echo ""
echo "✓ $DMG_OUT"
