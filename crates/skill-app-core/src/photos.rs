// SPDX-License-Identifier: GPL-3.0-only
//! Headsets' photos: picked by the device's name (its `deviceImage`) or by
//! the supported-devices catalog's image path, built into the app as PNGs
//! and decoded once.
//!
//! Every photo is in one style: the device cropped and centred on a 320 px
//! square, its plain background made transparent, so they all sit at the same
//! size on the same light tile ([`crate::widgets::photo_tile`]).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use threers::ui::image::ImageRef;

/// The photos, by file name: PNG, 320 px square.
const FILES: &[(&str, &[u8])] = &[
    (
        "antneuro-eego-24.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-24.png"),
    ),
    (
        "antneuro-eego-64.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-64.png"),
    ),
    (
        "antneuro-eego-8.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-8.png"),
    ),
    (
        "antneuro-eego-hub.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-hub.png"),
    ),
    (
        "antneuro-eego-mylab.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-mylab.png"),
    ),
    (
        "antneuro-eego-rt.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-rt.png"),
    ),
    (
        "antneuro-eego-sport.png",
        include_bytes!("../../skill-app/assets/devices/antneuro-eego-sport.png"),
    ),
    (
        "attentivu-glasses.png",
        include_bytes!("../../skill-app/assets/devices/attentivu-glasses.png"),
    ),
    (
        "awear-eeg.png",
        include_bytes!("../../skill-app/assets/devices/awear-eeg.png"),
    ),
    (
        "brainbit-flex.png",
        include_bytes!("../../skill-app/assets/devices/brainbit-flex.png"),
    ),
    (
        "brainbit-headband.png",
        include_bytes!("../../skill-app/assets/devices/brainbit-headband.png"),
    ),
    (
        "brainbit-pro.png",
        include_bytes!("../../skill-app/assets/devices/brainbit-pro.png"),
    ),
    (
        "brainmaster-atlantis.png",
        include_bytes!("../../skill-app/assets/devices/brainmaster-atlantis.png"),
    ),
    (
        "brainmaster-discovery.png",
        include_bytes!("../../skill-app/assets/devices/brainmaster-discovery.png"),
    ),
    (
        "brainmaster-freedom.png",
        include_bytes!("../../skill-app/assets/devices/brainmaster-freedom.png"),
    ),
    (
        "brainvision-rda.png",
        include_bytes!("../../skill-app/assets/devices/brainvision-rda.png"),
    ),
    (
        "cgx-aim-2.png",
        include_bytes!("../../skill-app/assets/devices/cgx-aim-2.png"),
    ),
    (
        "cgx-quick-20r-v1.png",
        include_bytes!("../../skill-app/assets/devices/cgx-quick-20r-v1.png"),
    ),
    (
        "cgx-quick-20r.png",
        include_bytes!("../../skill-app/assets/devices/cgx-quick-20r.png"),
    ),
    (
        "cgx-quick-32r.png",
        include_bytes!("../../skill-app/assets/devices/cgx-quick-32r.png"),
    ),
    (
        "cgx-quick-8r.png",
        include_bytes!("../../skill-app/assets/devices/cgx-quick-8r.png"),
    ),
    (
        "emotibit.png",
        include_bytes!("../../skill-app/assets/devices/emotibit.png"),
    ),
    (
        "emotiv-epoc-x.png",
        include_bytes!("../../skill-app/assets/devices/emotiv-epoc-x.png"),
    ),
    (
        "emotiv-flex-saline.png",
        include_bytes!("../../skill-app/assets/devices/emotiv-flex-saline.png"),
    ),
    (
        "emotiv-insight.png",
        include_bytes!("../../skill-app/assets/devices/emotiv-insight.png"),
    ),
    (
        "emotiv-mn8.png",
        include_bytes!("../../skill-app/assets/devices/emotiv-mn8.png"),
    ),
    (
        "emotiv-x-trodes.png",
        include_bytes!("../../skill-app/assets/devices/emotiv-x-trodes.png"),
    ),
    (
        "gtec-unicorn.png",
        include_bytes!("../../skill-app/assets/devices/gtec-unicorn.png"),
    ),
    (
        "idun-guardian.png",
        include_bytes!("../../skill-app/assets/devices/idun-guardian.png"),
    ),
    (
        "mendi-headband.png",
        include_bytes!("../../skill-app/assets/devices/mendi-headband.png"),
    ),
    (
        "muse-gen1.png",
        include_bytes!("../../skill-app/assets/devices/muse-gen1.png"),
    ),
    (
        "muse-gen2.png",
        include_bytes!("../../skill-app/assets/devices/muse-gen2.png"),
    ),
    (
        "muse-mw75.png",
        include_bytes!("../../skill-app/assets/devices/muse-mw75.png"),
    ),
    (
        "muse-s-athena.png",
        include_bytes!("../../skill-app/assets/devices/muse-s-athena.png"),
    ),
    (
        "muse-s-gen1.png",
        include_bytes!("../../skill-app/assets/devices/muse-s-gen1.png"),
    ),
    (
        "neurofield-q21.png",
        include_bytes!("../../skill-app/assets/devices/neurofield-q21.png"),
    ),
    (
        "neurosity-crown.png",
        include_bytes!("../../skill-app/assets/devices/neurosity-crown.png"),
    ),
    (
        "neurosky-mindwave.png",
        include_bytes!("../../skill-app/assets/devices/neurosky-mindwave.png"),
    ),
    (
        "openbci-cyton-daisy-wifi.png",
        include_bytes!("../../skill-app/assets/devices/openbci-cyton-daisy-wifi.png"),
    ),
    (
        "openbci-cyton-daisy.png",
        include_bytes!("../../skill-app/assets/devices/openbci-cyton-daisy.png"),
    ),
    (
        "openbci-cyton-wifi.png",
        include_bytes!("../../skill-app/assets/devices/openbci-cyton-wifi.png"),
    ),
    (
        "openbci-cyton.png",
        include_bytes!("../../skill-app/assets/devices/openbci-cyton.png"),
    ),
    (
        "openbci-galea.png",
        include_bytes!("../../skill-app/assets/devices/openbci-galea.png"),
    ),
    (
        "openbci-ganglion-wifi.png",
        include_bytes!("../../skill-app/assets/devices/openbci-ganglion-wifi.png"),
    ),
    (
        "openbci-ganglion.png",
        include_bytes!("../../skill-app/assets/devices/openbci-ganglion.png"),
    ),
    (
        "openbci-wifi-shield.png",
        include_bytes!("../../skill-app/assets/devices/openbci-wifi-shield.png"),
    ),
    (
        "oura-ring.png",
        include_bytes!("../../skill-app/assets/devices/oura-ring.png"),
    ),
    (
        "re-ak-nucleus-hermes.png",
        include_bytes!("../../skill-app/assets/devices/re-ak-nucleus-hermes.png"),
    ),
    (
        "vital-headphones.png",
        include_bytes!("../../skill-app/assets/devices/vital-headphones.png"),
    ),
    ("whoop.png", include_bytes!("../../skill-app/assets/devices/whoop.png")),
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
        // BrainBit before "flex", which is otherwise Emotiv's.
        _ if has("brainbit") && has("flex") => "brainbit-flex.png",
        _ if has("brainbit") && (has("pro") || has("2")) => "brainbit-pro.png",
        _ if has("brainbit") => "brainbit-headband.png",
        _ if has("insight") => "emotiv-insight.png",
        _ if has("flex") => "emotiv-flex-saline.png",
        _ if has("mn8") => "emotiv-mn8.png",
        _ if has("epoc") => "emotiv-epoc-x.png",
        _ if has("galea") => "openbci-galea.png",
        _ if has("ganglion") => "openbci-ganglion.png",
        _ if has("cyton") && has("daisy") => "openbci-cyton-daisy.png",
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
        _ if has("unicorn") || has("gtec") || has("g.tec") => "gtec-unicorn.png",
        _ if has("neurosity") || has("crown") || has("notion") => "neurosity-crown.png",
        _ if has("mindwave") || has("neurosky") => "neurosky-mindwave.png",
        _ if has("neurofield") || has("q21") => "neurofield-q21.png",
        _ if has("brainvision") => "brainvision-rda.png",
        _ if has("brainmaster") || has("atlantis") => "brainmaster-atlantis.png",
        _ if has("oura") => "oura-ring.png",
        _ => return None,
    })
}

/// The photo for a catalog image path (`/devices/whoop.jpg`): the built-in
/// PNG of the same name, whatever the path's extension.
pub fn for_catalog(path: &str) -> Option<&'static str> {
    let stem = path.rsplit('/').next()?.rsplit_once('.').map_or(path, |(s, _)| s);
    FILES
        .iter()
        .map(|(f, _)| *f)
        .find(|f| f.strip_suffix(".png") == Some(stem))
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
        assert_eq!(for_device("BrainBit Flex 8"), Some("brainbit-flex.png"));
        assert_eq!(for_device("FLEX Saline"), Some("emotiv-flex-saline.png"));
        assert_eq!(for_device("Neurosity Crown"), Some("neurosity-crown.png"));
        assert_eq!(for_device("SkillVirtualEEG"), None);
    }

    /// Every model in the supported-devices catalog has a photo.
    #[test]
    fn every_catalog_model_has_a_photo() {
        for company in skill_data::device::supported_companies() {
            for d in &company.devices {
                let file = for_catalog(&d.image).unwrap_or_else(|| panic!("no photo for {}", d.image));
                assert!(image(file).is_some(), "{file}");
            }
        }
        assert_eq!(for_catalog("/devices/whoop.jpg"), Some("whoop.png"));
        assert_eq!(for_catalog("/devices/nope.png"), None);
    }
}
