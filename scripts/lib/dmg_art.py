#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""DMG artwork, shared by the macOS (dmgbuild) and Linux (hfsplus) DMG builds.

    dmg_art.py background ICON_PNG VERSION PRODUCT OUT_DIR [Light|Dark]
        → OUT_DIR/background.png (660×520), background@2x.png, bg_color.txt
    dmg_art.py volume-icon ICON_PNG VERSION OUT_ICNS
        → the app icon with a "vX.Y.Z" badge, as .icns
    dmg_art.py background-tiff DIR OUT_TIFF
        → DIR/background.png + background@2x.png as one multi-resolution TIFF
          (what dmgbuild puts in the image as .background.tiff)

Runs anywhere Pillow does: text uses the app's own Inter (then system fonts,
then DejaVu on Linux), and the .icns comes from `iconutil` on macOS or
Pillow's ICNS writer elsewhere.
"""

import os
import shutil
import subprocess
import sys
import tempfile

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
FONTS = [
    os.path.join(ROOT, "crates/skill-app/assets/fonts/Inter.ttf"),
    "/System/Library/Fonts/Helvetica.ttc",
    "/System/Library/Fonts/SFNS.ttf",
    "/Library/Fonts/Arial.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
]


def font(size):
    for path in FONTS:
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    return ImageFont.load_default(size)


def centered(draw, w, y, text, fnt, fill):
    box = draw.textbbox((0, 0), text, font=fnt)
    draw.text(((w - (box[2] - box[0])) // 2, y), text, fill=fill, font=fnt)


def background(icon_path, version, product, out_dir, appearance="Light"):
    dark = appearance.lower() == "dark"
    bg_color = (30, 30, 30, 255) if dark else (240, 240, 245, 255)
    txt = (220, 220, 225, 255) if dark else (40, 40, 45, 255)
    dim = (130, 130, 135, 255) if dark else (120, 120, 125, 255)
    with open(os.path.join(out_dir, "bg_color.txt"), "w") as f:
        f.write("#1e1e1e" if dark else "#f0f0f5")
    icon = Image.open(icon_path).convert("RGBA")
    for scale, name in ((1, "background.png"), (2, "background@2x.png")):
        w, h = 660 * scale, 520 * scale
        img = Image.new("RGBA", (w, h), bg_color)
        draw = ImageDraw.Draw(img)
        size = 128 * scale
        top = 28 * scale
        logo = icon.resize((size, size), Image.LANCZOS)
        img.paste(logo, ((w - size) // 2, top), logo)
        centered(draw, w, top + size + 10 * scale, product, font(20 * scale), txt)
        centered(draw, w, top + size + 40 * scale, f"v{version}", font(14 * scale), dim)
        centered(draw, w, h - 24 * scale, "Drag to Applications to install", font(12 * scale), dim)
        img.save(os.path.join(out_dir, name), "PNG")
    print(f"  ✓ background image ({'dark' if dark else 'light'}, logo + v{version}, 660×520 @1x + @2x)")


def badged(icon, sz, badge):
    img = icon.resize((sz, sz), Image.LANCZOS)
    if sz >= 64:
        draw = ImageDraw.Draw(img)
        fnt = font(max(8, sz // 8))
        box = draw.textbbox((0, 0), badge, font=fnt)
        tw, th = box[2] - box[0], box[3] - box[1]
        px, py = max(2, sz // 64), max(1, sz // 128)
        bw, bh = tw + px * 2, th + py * 2
        bx, by = sz - bw - max(1, sz // 32), sz - bh - max(1, sz // 32)
        draw.rounded_rectangle([bx, by, bx + bw, by + bh], radius=max(2, sz // 64), fill=(0, 0, 0, 180))
        draw.text((bx + px, by + py - 1), badge, fill=(255, 255, 255, 230), font=fnt)
    return img


def volume_icon(icon_path, version, out_icns):
    icon = Image.open(icon_path).convert("RGBA")
    badge = f"v{version}"
    if shutil.which("iconutil"):
        with tempfile.TemporaryDirectory() as tmp:
            iconset = os.path.join(tmp, "VolumeIcon.iconset")
            os.makedirs(iconset)
            for sz in (16, 32, 64, 128, 256, 512, 1024):
                img = badged(icon, sz, badge)
                if sz <= 512:
                    img.save(os.path.join(iconset, f"icon_{sz}x{sz}.png"))
                if sz // 2 in (16, 32, 128, 256, 512):
                    img.save(os.path.join(iconset, f"icon_{sz // 2}x{sz // 2}@2x.png"))
            subprocess.run(["iconutil", "--convert", "icns", "--output", out_icns, iconset], check=True)
    else:
        # Pillow writes every size of `sizes` from the 1024 px image, so the
        # badge is drawn per size first and handed over via append_images.
        sizes = (16, 32, 64, 128, 256, 512, 1024)
        imgs = [badged(icon, sz, badge) for sz in sizes]
        imgs[-1].save(out_icns, format="ICNS", append_images=imgs[:-1])
    print(f"  ✓ volume icon (app icon + {badge} badge)")


def background_tiff(d, out):
    one = os.path.join(d, "background.png")
    two = os.path.join(d, "background@2x.png")
    if shutil.which("tiffutil"):
        subprocess.run(["tiffutil", "-cathidpicheck", one, two, "-out", out], check=True, capture_output=True)
    else:
        # Same 660×520-point image at 72 and 144 dpi: Finder picks the frame
        # for the display's scale.
        lo = Image.open(one).convert("RGBA")
        hi = Image.open(two).convert("RGBA")
        hi.encoderinfo = {"dpi": (144, 144)}
        lo.save(out, format="TIFF", save_all=True, append_images=[hi], dpi=(72, 72), compression="tiff_lzw")
    print("  ✓ background TIFF (1x + 2x)")


if __name__ == "__main__":
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "background":
        background(*args)
    elif cmd == "volume-icon":
        volume_icon(*args)
    elif cmd == "background-tiff":
        background_tiff(*args)
    else:
        sys.exit(f"unknown command {cmd}")
