// SPDX-License-Identifier: GPL-3.0-only
//! Headsets' photos, as the web app showed them: picked by the device's
//! name (its `deviceImage`), built into the app as PNGs, decoded once.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use threers::ui::image::ImageRef;

/// The photos, by file name: PNG, at most 320 px.
const FILES: &[(&str, &[u8])] = &[
    (
        "muse-s-athena.png",
        include_bytes!("../assets/devices/muse-s-athena.png"),
    ),
    ("muse-s-gen1.png", include_bytes!("../assets/devices/muse-s-gen1.png")),
    ("muse-gen2.png", include_bytes!("../assets/devices/muse-gen2.png")),
    ("muse-gen1.png", include_bytes!("../assets/devices/muse-gen1.png")),
    ("muse-mw75.png", include_bytes!("../assets/devices/muse-mw75.png")),
    (
        "idun-guardian.png",
        include_bytes!("../assets/devices/idun-guardian.png"),
    ),
    (
        "openbci-ganglion.png",
        include_bytes!("../assets/devices/openbci-ganglion.png"),
    ),
    (
        "openbci-cyton.png",
        include_bytes!("../assets/devices/openbci-cyton.png"),
    ),
    (
        "re-ak-nucleus-hermes.png",
        include_bytes!("../assets/devices/re-ak-nucleus-hermes.png"),
    ),
    (
        "mendi-headband.png",
        include_bytes!("../assets/devices/mendi-headband.png"),
    ),
    ("whoop.png", include_bytes!("../assets/devices/whoop.png")),
    ("emotibit.png", include_bytes!("../assets/devices/emotibit.png")),
    ("awear-eeg.png", include_bytes!("../assets/devices/awear-eeg.png")),
    (
        "attentivu-glasses.png",
        include_bytes!("../assets/devices/attentivu-glasses.png"),
    ),
    (
        "cgx-quick-32r.png",
        include_bytes!("../assets/devices/cgx-quick-32r.png"),
    ),
    (
        "cgx-quick-20r-v1.png",
        include_bytes!("../assets/devices/cgx-quick-20r-v1.png"),
    ),
    (
        "cgx-quick-20r.png",
        include_bytes!("../assets/devices/cgx-quick-20r.png"),
    ),
    ("cgx-quick-8r.png", include_bytes!("../assets/devices/cgx-quick-8r.png")),
    ("cgx-aim-2.png", include_bytes!("../assets/devices/cgx-aim-2.png")),
    (
        "antneuro-eego-mylab.png",
        include_bytes!("../assets/devices/antneuro-eego-mylab.png"),
    ),
    (
        "emotiv-insight.png",
        include_bytes!("../assets/devices/emotiv-insight.png"),
    ),
    (
        "emotiv-flex-saline.png",
        include_bytes!("../assets/devices/emotiv-flex-saline.png"),
    ),
    ("emotiv-mn8.png", include_bytes!("../assets/devices/emotiv-mn8.png")),
    (
        "emotiv-epoc-x.png",
        include_bytes!("../assets/devices/emotiv-epoc-x.png"),
    ),
    (
        "vital-headphones.png",
        include_bytes!("../assets/devices/vital-headphones.png"),
    ),
];

/// The photo for a device called `name` (as the web app chose it), by file.
pub fn for_device(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    let has = |s: &str| n.contains(s);
    Some(match () {
        // Athena (Muse S gen 2) advertises as "MuseS-XXXX".
        _ if has("muses") => "muse-s-athena.png",
        _ if has("muse-s") || has("muse s") => "muse-s-gen1.png",
        _ if has("muse-2") || has("muse2") || has("muse 2") => "muse-gen2.png",
        _ if has("muse") => "muse-gen1.png",
        _ if has("mw75") || has("neurable") => "muse-mw75.png",
        _ if has("antneuro") || has("eego") => "antneuro-eego-mylab.png",
        _ if has("idun") || has("guardian") || n.starts_with("ige") => "idun-guardian.png",
        _ if has("insight") => "emotiv-insight.png",
        _ if has("flex") => "emotiv-flex-saline.png",
        _ if has("mn8") => "emotiv-mn8.png",
        _ if has("epoc") => "emotiv-epoc-x.png",
        _ if has("ganglion") => "openbci-ganglion.png",
        _ if has("cyton") => "openbci-cyton.png",
        _ if has("hermes") => "re-ak-nucleus-hermes.png",
        _ if has("mendi") => "mendi-headband.png",
        _ if has("whoop") => "whoop.png",
        _ if has("emotibit") => "emotibit.png",
        _ if has("awear") || has("luca") => "awear-eeg.png",
        _ if has("vital") => "vital-headphones.png",
        _ if has("atu") || has("attentivu") => "attentivu-glasses.png",
        _ if has("quick-32") || has("q32") => "cgx-quick-32r.png",
        _ if has("quick-20r-v1") || has("q20r-v1") => "cgx-quick-20r-v1.png",
        _ if has("quick-20") || has("q20") || has("cognionics") || has("cgx") => "cgx-quick-20r.png",
        _ if has("quick-8") || has("q8") => "cgx-quick-8r.png",
        _ if has("aim-2") || has("aim2") => "cgx-aim-2.png",
        _ => return None,
    })
}

/// The photo `file`, decoded (once, then kept).
pub fn image(file: &str) -> Option<ImageRef> {
    static DECODED: OnceLock<Mutex<HashMap<&'static str, ImageRef>>> = OnceLock::new();
    let (name, bytes) = FILES.iter().find(|(f, _)| *f == file)?;
    let mut cache = DECODED.get_or_init(Mutex::default).lock().ok()?;
    if let Some(i) = cache.get(name) {
        return Some(i.clone());
    }
    let png = threers::decode_png(bytes).ok()?;
    let image = threers::ui::image::Image::new(png.width, png.height, png.rgba).ok()?;
    cache.insert(name, image.clone());
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each photo the names lead to is built in, and decodes.
    #[test]
    fn every_named_photo_decodes() {
        for (file, _) in FILES {
            assert!(image(file).is_some(), "{file}");
        }
        assert_eq!(for_device("MuseS-1A2B"), Some("muse-s-athena.png"));
        assert_eq!(for_device("Muse-2 Demo"), Some("muse-gen2.png"));
        assert_eq!(for_device("OpenBCI Cyton"), Some("openbci-cyton.png"));
        assert_eq!(for_device("EPOC X (A1B2)"), Some("emotiv-epoc-x.png"));
        assert_eq!(for_device("SkillVirtualEEG"), None);
    }
}
