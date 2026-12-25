#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The DMG window layout, in one place for both DMG builds.

    dmg_layout.py spec OUT_JSON APP ICNS BACKGROUND BG_COLOR_FILE ROOT
        → dmgbuild's appdmg-style spec (macOS build, scripts/create-macos-dmg.sh)
    dmg_layout.py ds-store STAGE VOLUME_NAME VOLUME_CREATED
        → STAGE/.DS_Store for an image built without Finder (Linux build,
          scripts/package-macos-linux.sh). VOLUME_CREATED is the HFS+ volume
          header's create date (seconds since 1904, as stored).

The .DS_Store is what dmgbuild writes (window, icon view options, icon
positions); the background is referenced by an alias built by hand, since
there is no mounted volume to resolve one from. Finder resolves it by volume
name and path, so the catalog node IDs in it need not match.
"""

import datetime
import json
import os
import sys

TITLE = "NeuroSkill"
WINDOW = (660, 520)
ICON_SIZE = 80
# (name in the image, x, y) — the app and the Applications link, then the docs.
ICONS = [("NeuroSkill.app", 180, 230), ("Applications", 480, 230)]
DOCS = [("README.md", 140, 390), ("LICENSE", 330, 390), ("CHANGELOG.md", 520, 390)]
BACKGROUND = ".background.tiff"


def spec(out, app, icns, background, bg_color_file, root):
    s = {
        "title": TITLE,
        "format": "ULFO",
        "window": {"size": {"width": WINDOW[0], "height": WINDOW[1]}},
        "icon-size": ICON_SIZE,
        "contents": [
            {"x": ICONS[0][1], "y": ICONS[0][2], "type": "file", "path": app},
            {"x": ICONS[1][1], "y": ICONS[1][2], "type": "link", "path": "/Applications"},
        ],
    }
    if os.path.exists(icns):
        s["icon"] = icns
    if os.path.exists(background):
        s["background"] = background
    elif os.path.exists(bg_color_file):
        s["background-color"] = open(bg_color_file).read().strip()
    for name, x, y in DOCS:
        p = os.path.join(root, name)
        if os.path.exists(p):
            s["contents"].append({"x": x, "y": y, "type": "file", "path": p})
    with open(out, "w") as f:
        json.dump(s, f, indent=2)
    print("  DMG spec:", json.dumps(s, indent=2))


def ds_store(stage, volume, created):
    from ds_store import DSStore
    from mac_alias import (
        ALIAS_FIXED_DISK,
        ALIAS_KIND_FILE,
        Alias,
        TargetInfo,
        VolumeInfo,
    )

    epoch_1904 = datetime.datetime(1904, 1, 1, tzinfo=datetime.timezone.utc)
    when = epoch_1904 + datetime.timedelta(seconds=int(created))
    w, h = WINDOW
    bwsp = {
        "ShowStatusBar": False,
        "WindowBounds": f"{{{{100, 100}}, {{{w}, {h}}}}}",
        "ContainerShowSidebar": False,
        "PreviewPaneVisibility": False,
        "SidebarWidth": 180,
        "ShowTabView": False,
        "ShowToolbar": False,
        "ShowPathbar": False,
        "ShowSidebar": False,
    }
    icvp = {
        "viewOptionsVersion": 1,
        "backgroundType": 1,
        "backgroundColorRed": 1.0,
        "backgroundColorGreen": 1.0,
        "backgroundColorBlue": 1.0,
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        "gridSpacing": 100.0,
        "arrangeBy": "none",
        "showIconPreview": False,
        "showItemInfo": False,
        "labelOnBottom": True,
        "textSize": 16.0,
        "iconSize": float(ICON_SIZE),
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
    }
    if os.path.exists(os.path.join(stage, BACKGROUND)):
        alias = Alias(
            volume=VolumeInfo(volume, when, b"H+", ALIAS_FIXED_DISK, 0, b"\0\0", posix_path=f"/Volumes/{volume}"),
            target=TargetInfo(
                ALIAS_KIND_FILE,
                BACKGROUND,
                2,  # the volume root's catalog node ID
                0,
                when,
                b"\0\0\0\0",
                b"\0\0\0\0",
                folder_name=volume,
                carbon_path=f"{volume}:{BACKGROUND}",
                posix_path=f"/{BACKGROUND}",
            ),
        )
        icvp["backgroundType"] = 2
        icvp["backgroundImageAlias"] = alias.to_bytes()
    path = os.path.join(stage, ".DS_Store")
    if os.path.exists(path):
        os.remove(path)
    with DSStore.open(path, "w+") as d:
        d["."]["vSrn"] = ("long", 1)
        d["."]["bwsp"] = bwsp
        d["."]["icvl"] = ("type", b"icnv")
        d["."]["icvp"] = icvp
        for name, x, y in ICONS + DOCS:
            if os.path.lexists(os.path.join(stage, name)):
                d[name]["Iloc"] = (x, y)
    print(f"  ✓ .DS_Store (window {w}×{h}, {len(ICONS + DOCS)} icon positions)")


if __name__ == "__main__":
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "spec":
        spec(*args)
    elif cmd == "ds-store":
        ds_store(*args)
    else:
        sys.exit(f"unknown command {cmd}")
