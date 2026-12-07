#!/usr/bin/env bash
# ── Linux portable tarball ────────────────────────────────────────────────────
#
# The app's portable folder (scripts/assemble-native.mjs: neuroskill and
# resources/), with skill-tty, an icon and a .desktop file beside them,
# archived as dist/linux/<target>/NeuroSkill_<ver>_linux-<arch>.tar.gz.
# Unpacked anywhere it runs as is; it is also the update the app's updater
# lays over an installed folder.
#
# Usage: scripts/package-linux-dist.sh [--target <triple>] [--skip-build] [--output <dir>]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

target=""
skip_build=0
output_root=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --target) target="${2:-}"; shift 2 ;;
    --skip-build) skip_build=1; shift ;;
    --output) output_root="${2:-}"; shift 2 ;;
    *)
      echo "Unknown argument: $1" >&2
      echo "Usage: $0 [--target <triple>] [--skip-build] [--output <dir>]" >&2
      exit 1
      ;;
  esac
done

if [[ -z "$target" ]]; then
  case "$(uname -m)" in
    x86_64) target="x86_64-unknown-linux-gnu" ;;
    aarch64) target="aarch64-unknown-linux-gnu" ;;
    *) echo "Unsupported host arch: $(uname -m). Pass --target." >&2; exit 1 ;;
  esac
fi
output_root="${output_root:-$ROOT_DIR/dist/linux/$target}"
version="$(head -n1 "$ROOT_DIR/VERSION" | tr -d '[:space:]')"
release_dir="$ROOT_DIR/target/$target/release"

echo "→ Linux portable package: $target v$version"
if [[ "$skip_build" -eq 0 ]]; then
  node "$ROOT_DIR/scripts/compile-product.mjs" --target "$target" --release
fi

tty="$release_dir/skill-tty"
if [[ ! -f "$tty" ]]; then
  echo "ERROR: skill-tty not found at $tty (node scripts/compile-product.mjs --target $target)" >&2
  exit 1
fi

# The folder (and a first archive, replaced below once the extras are in).
node "$ROOT_DIR/scripts/assemble-native.mjs" --target "$target" --version "$version" --extra "$tty" >/dev/null
folder="$release_dir/bundle/native/NeuroSkill"
chmod +x "$folder/skill-tty"
cp "$ROOT_DIR/app/icons/128x128.png" "$folder/icon.png"
cp "$ROOT_DIR/LICENSE" "$folder/LICENSE"
cat > "$folder/neuroskill.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=NeuroSkill
Comment=Neurofeedback and local AI assistant
Exec=neuroskill
Icon=neuroskill
Terminal=false
Categories=Education;Science;
EOF

arch="${target%%-*}"
mkdir -p "$output_root"
tarball="$output_root/NeuroSkill_${version}_linux-${arch}.tar.gz"
rm -f "$tarball"
tar -czf "$tarball" -C "$(dirname "$folder")" "$(basename "$folder")"
echo "✓ $tarball"
