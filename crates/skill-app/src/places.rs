// SPDX-License-Identifier: GPL-3.0-only
//! Where each window of one screen (Raw Signal, a label, the focus timer)
//! was last: its size and place on the screen, in logical points, kept
//! beside the app's other files (`windows.json`), so it opens there again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn path() -> Option<std::path::PathBuf> {
    Some(crate::single::dir()?.join("windows.json"))
}

fn all() -> BTreeMap<String, Place> {
    path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Where the window called `name` was last, if it was.
pub fn load(name: &str) -> Option<Place> {
    all().get(name).copied()
}

/// The window called `name` was last at `place`: written on a thread of its
/// own (never the UI's), one write at a time.
pub fn save(name: &str, place: Place) {
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let name = name.to_string();
    let write = move || {
        let _one = WRITING.lock();
        let mut places = all();
        places.insert(name, place);
        if let (Some(p), Ok(json)) = (path(), serde_json::to_vec_pretty(&places)) {
            let _ = p.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(p, json);
        }
    };
    if std::thread::Builder::new().name("places".into()).spawn(write).is_err() {
        log::warn!("could not save a window's place");
    }
}

/// Every window's place forgotten: each opens where it first did.
pub fn reset() {
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
}

/// Whether `place`'s top left is on one of `screens` (x, y, width, height, in
/// points): a window is not opened off every screen (one taken away since).
pub fn on_a_screen(place: &Place, screens: &[(f64, f64, f64, f64)]) -> bool {
    screens.iter().any(|&(x, y, w, h)| {
        // (its bar's middle, which must be reachable to move it)
        let (px, py) = (place.x + place.width / 2.0, place.y + 10.0);
        px >= x && px < x + w && py >= y && py < y + h
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_off_every_screen_is_not_put_back_there() {
        let p = Place {
            x: 100.0,
            y: 100.0,
            width: 400.0,
            height: 300.0,
        };
        let screens = [(0.0, 0.0, 1440.0, 900.0)];
        assert!(on_a_screen(&p, &screens));
        let gone = Place { x: 2000.0, ..p };
        assert!(!on_a_screen(&gone, &screens), "the screen it was on is gone");
    }
}
