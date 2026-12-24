// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! SSVEP settings: detector tuning and the layouts a run can show.
//!
//! A *layout* is one or more *pages* of targets. Target `i` of every page
//! flickers at the layout's frequency `i`, so a run keeps one detector (and
//! one resting baseline) across page changes. Selecting a target runs its
//! [`SsvepAction`] and, with `goto`, turns to another page: the speller is
//! a page of letter groups whose targets open a page of letters.
//!
//! A layout is for one *paradigm*. SSVEP targets flicker at different
//! frequencies; cVEP targets all flash one binary code, each shifted by its
//! own lag (in bits), which allows many more targets but needs a one-off
//! calibration per headset.
//!
//! Built-in layouts are not stored; [`SsvepSettings::layouts`] holds the
//! user's own, which may not reuse a built-in id.

use serde::{Deserialize, Serialize};
use skill_eeg::cvep::{spread_lags, CvepConfig};
use skill_eeg::ssvep::{SsvepConfig, DEFAULT_FREQUENCIES};

/// Seconds of rest recorded before each SSVEP run (stimulus off).
pub const DEFAULT_BASELINE_S: f64 = 6.0;

/// Seconds of cVEP calibration (~38 code cycles).
pub const DEFAULT_CALIBRATION_S: f64 = 40.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SsvepSettings {
    /// Detector tuning. Its frequencies are used by layouts that give none.
    pub detector: SsvepConfig,
    /// Seconds of rest before each run, to measure the resting baseline.
    pub baseline_s: f64,
    /// cVEP detector tuning and code.
    pub cvep: CvepConfig,
    /// Seconds of cVEP calibration.
    pub calibration_s: f64,
    /// The user's layouts (built-ins are not stored).
    pub layouts: Vec<SsvepLayout>,
}

impl Default for SsvepSettings {
    fn default() -> Self {
        Self {
            detector: SsvepConfig::default(),
            baseline_s: DEFAULT_BASELINE_S,
            cvep: CvepConfig::default(),
            calibration_s: DEFAULT_CALIBRATION_S,
            layouts: Vec::new(),
        }
    }
}

impl SsvepSettings {
    /// Built-in layouts, then the user's.
    pub fn all_layouts(&self) -> Vec<SsvepLayout> {
        let mut all = builtin_layouts();
        all.extend(self.layouts.iter().cloned());
        all
    }

    pub fn layout(&self, id: &str) -> Option<SsvepLayout> {
        self.all_layouts().into_iter().find(|l| l.id == id)
    }

    /// Check the user's layouts: each valid, ids unique and not built-in.
    pub fn validate_layouts(&self, layouts: &[SsvepLayout]) -> Result<(), String> {
        let builtin: Vec<String> = builtin_layouts().into_iter().map(|l| l.id).collect();
        for (i, layout) in layouts.iter().enumerate() {
            if builtin.contains(&layout.id) {
                return Err(format!("layout id \"{}\" is a built-in layout", layout.id));
            }
            if layouts[..i].iter().any(|l| l.id == layout.id) {
                return Err(format!("layout id \"{}\" is used twice", layout.id));
            }
            layout.check(self)?;
        }
        Ok(())
    }
}

/// What selecting a target does, besides being reported.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SsvepAction {
    /// Nothing: the selection is reported (event + marker) and that is all.
    #[default]
    None,
    /// Append `text` to the run's text.
    Type { text: String },
    /// Remove the last character of the run's text.
    Backspace,
    /// Empty the run's text.
    Clear,
    /// Hand the run's text to the chat (as a draft) and empty it.
    Send,
    /// Hand a fixed `text` to the chat (as a draft).
    Chat { text: String },
    /// End the run.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SsvepTarget {
    /// What the target shows.
    pub label: String,
    #[serde(default)]
    pub action: SsvepAction,
    /// Page to turn to after the selection (index into `pages`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goto: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SsvepPage {
    pub targets: Vec<SsvepTarget>,
}

/// How a layout's targets are told apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paradigm {
    /// Each target flickers at its own frequency.
    #[default]
    Ssvep,
    /// Each target flashes the code shifted by its own lag.
    Cvep,
}

/// How a target's brightness moves between dark and lit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waveform {
    /// Smoothly: SSVEP, a sine at the target's frequency; cVEP, each bit
    /// eased in and out with a raised cosine (gentler on the eyes).
    Sine,
    /// Hard on and off: SSVEP, a square wave at the target's frequency;
    /// cVEP, each bit fully on or off.
    Square,
}

impl Waveform {
    /// A paradigm's waveform when a run asks for none: SSVEP's sine, cVEP's
    /// square (as each was drawn before there was a choice).
    pub fn default_for(paradigm: Paradigm) -> Self {
        match paradigm {
            Paradigm::Ssvep => Waveform::Sine,
            Paradigm::Cvep => Waveform::Square,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SsvepLayout {
    /// Stable id (`speller`, or the user's own).
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub paradigm: Paradigm,
    /// cVEP: lag (bits) of target position `i` on every page. Absent: spread
    /// evenly over the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lags: Option<Vec<usize>>,
    /// Frequency (Hz) of target position `i` on every page. Absent: the
    /// detector's frequencies, as many as the largest page needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequencies: Option<Vec<f64>>,
    pub pages: Vec<SsvepPage>,
    /// Built in (not editable). Set on output, ignored on input.
    #[serde(default)]
    pub builtin: bool,
}

impl SsvepLayout {
    /// Most targets on any page.
    pub fn max_targets(&self) -> usize {
        self.pages.iter().map(|p| p.targets.len()).max().unwrap_or(0)
    }

    /// Check the layout against the settings it would run with.
    pub fn check(&self, settings: &SsvepSettings) -> Result<(), String> {
        match self.paradigm {
            Paradigm::Ssvep => self.frequencies_or(&settings.detector).map(drop),
            Paradigm::Cvep => self.lags_or(&settings.cvep).map(drop),
        }
    }

    /// cVEP: the lags the run uses: the layout's own, else spread evenly
    /// over the code. Validates the layout on the way.
    pub fn lags_or(&self, cvep: &CvepConfig) -> Result<Vec<usize>, String> {
        self.check_pages()?;
        let n = self.max_targets();
        let lags = match &self.lags {
            Some(l) => l.clone(),
            None => spread_lags(n, cvep.code.len()),
        };
        if lags.len() < n {
            return Err(format!(
                "layout \"{}\" has {n} targets on a page but only {} lags",
                self.id,
                lags.len()
            ));
        }
        Ok(lags)
    }

    /// The frequencies the run uses: the layout's own, else the first
    /// `max_targets` of the detector's. Validates the layout on the way.
    pub fn frequencies_or(&self, detector: &SsvepConfig) -> Result<Vec<f64>, String> {
        self.check_pages()?;
        let n = self.max_targets();
        let freqs = match &self.frequencies {
            Some(f) => f.clone(),
            None => detector.frequencies.iter().copied().take(n).collect(),
        };
        if freqs.len() < n {
            return Err(format!(
                "layout \"{}\" has {n} targets on a page but only {} frequencies",
                self.id,
                freqs.len()
            ));
        }
        Ok(freqs)
    }

    fn check_pages(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("a layout needs an id".into());
        }
        if self.pages.is_empty() {
            return Err(format!("layout \"{}\" has no pages", self.id));
        }
        for (p, page) in self.pages.iter().enumerate() {
            if page.targets.len() < 2 {
                return Err(format!("layout \"{}\" page {p} needs at least 2 targets", self.id));
            }
            for t in &page.targets {
                if t.label.trim().is_empty() {
                    return Err(format!("layout \"{}\" page {p} has a target without a label", self.id));
                }
                if t.goto.is_some_and(|g| g >= self.pages.len()) {
                    return Err(format!(
                        "layout \"{}\" target \"{}\" goes to a missing page",
                        self.id, t.label
                    ));
                }
            }
        }
        Ok(())
    }
}

fn target(label: &str, action: SsvepAction, goto: Option<usize>) -> SsvepTarget {
    SsvepTarget {
        label: label.into(),
        action,
        goto,
    }
}

fn plain(label: &str) -> SsvepTarget {
    target(label, SsvepAction::None, None)
}

fn typed(text: &str) -> SsvepTarget {
    target(text, SsvepAction::Type { text: text.into() }, Some(0))
}

/// The layouts every install has.
pub fn builtin_layouts() -> Vec<SsvepLayout> {
    // Speller: page 0 holds six letter groups and Send; each group opens a
    // page of six characters plus Back. Seven targets on every page.
    const GROUPS: [&str; 5] = ["ABCDEF", "GHIJKL", "MNOPQR", "STUVWX", "YZ.,?!"];
    let mut home: Vec<SsvepTarget> = GROUPS
        .iter()
        .enumerate()
        .map(|(i, g)| target(g, SsvepAction::None, Some(i + 1)))
        .collect();
    home.push(target("␣ ⌫ ✕", SsvepAction::None, Some(GROUPS.len() + 1)));
    home.push(target("➤", SsvepAction::Send, Some(0)));

    let back = || target("↩", SsvepAction::None, Some(0));
    let mut speller = vec![SsvepPage { targets: home }];
    for g in GROUPS {
        let mut targets: Vec<SsvepTarget> = g.chars().map(|c| typed(&c.to_string())).collect();
        targets.push(back());
        speller.push(SsvepPage { targets });
    }
    speller.push(SsvepPage {
        targets: vec![
            target("␣", SsvepAction::Type { text: " ".into() }, Some(0)),
            target("⌫", SsvepAction::Backspace, Some(0)),
            target("✕", SsvepAction::Clear, Some(0)),
            typed("'"),
            typed("-"),
            typed(":"),
            back(),
        ],
    });

    vec![
        SsvepLayout {
            id: "yes-no".into(),
            name: "Yes / No".into(),
            paradigm: Paradigm::Ssvep,
            lags: None,
            frequencies: Some(vec![8.0, 13.0]),
            pages: vec![SsvepPage {
                targets: vec![plain("Yes"), plain("No")],
            }],
            builtin: true,
        },
        SsvepLayout {
            id: "directions".into(),
            name: "Directions".into(),
            paradigm: Paradigm::Ssvep,
            lags: None,
            frequencies: Some(vec![8.0, 10.0, 12.0, 14.0]),
            pages: vec![SsvepPage {
                targets: vec![plain("↑"), plain("→"), plain("↓"), plain("←")],
            }],
            builtin: true,
        },
        SsvepLayout {
            id: "speller".into(),
            name: "Speller".into(),
            paradigm: Paradigm::Ssvep,
            lags: None,
            frequencies: Some(DEFAULT_FREQUENCIES[..7].to_vec()),
            pages: speller,
            builtin: true,
        },
        cvep_layout("cvep-yes-no", "Yes / No (cVEP)", vec![plain("Yes"), plain("No")]),
        cvep_layout(
            "cvep-directions",
            "Directions (cVEP)",
            vec![plain("↑"), plain("→"), plain("↓"), plain("←")],
        ),
        cvep_speller(),
    ]
}

/// One-page cVEP layout, lags spread evenly over the default code.
fn cvep_layout(id: &str, name: &str, targets: Vec<SsvepTarget>) -> SsvepLayout {
    SsvepLayout {
        id: id.into(),
        name: name.into(),
        paradigm: Paradigm::Cvep,
        lags: None,
        frequencies: None,
        pages: vec![SsvepPage { targets }],
        builtin: true,
    }
}

/// cVEP speller: 31 targets on one page, one look per character — A–Z,
/// space, backspace, `.`, `?` and send. Lags 2 bits apart (33 ms at 60 bit/s)
/// use 62 of the 63-bit code.
fn cvep_speller() -> SsvepLayout {
    let stay = |label: &str, action: SsvepAction| target(label, action, None);
    let mut targets: Vec<SsvepTarget> = ('A'..='Z')
        .map(|c| stay(&c.to_string(), SsvepAction::Type { text: c.to_string() }))
        .collect();
    targets.push(stay("␣", SsvepAction::Type { text: " ".into() }));
    targets.push(stay("⌫", SsvepAction::Backspace));
    targets.push(stay(".", SsvepAction::Type { text: ".".into() }));
    targets.push(stay("?", SsvepAction::Type { text: "?".into() }));
    targets.push(stay("➤", SsvepAction::Send));
    SsvepLayout {
        id: "cvep-speller".into(),
        name: "Speller (cVEP)".into(),
        paradigm: Paradigm::Cvep,
        lags: Some((0..targets.len()).map(|i| 2 * i).collect()),
        frequencies: None,
        pages: vec![SsvepPage { targets }],
        builtin: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_layouts_are_valid() {
        let settings = SsvepSettings::default();
        for layout in builtin_layouts() {
            assert!(layout.builtin);
            match layout.paradigm {
                Paradigm::Ssvep => {
                    let freqs = layout.frequencies_or(&settings.detector).unwrap();
                    let config = SsvepConfig {
                        frequencies: freqs,
                        ..settings.detector.clone()
                    };
                    assert!(config.validate(256.0).is_ok(), "{}", layout.id);
                }
                Paradigm::Cvep => {
                    let lags = layout.lags_or(&settings.cvep).unwrap();
                    assert!(settings.cvep.validate(256.0, &lags).is_ok(), "{}", layout.id);
                }
            }
        }
    }

    #[test]
    fn cvep_speller_types_every_letter_in_one_look() {
        let speller = builtin_layouts().into_iter().find(|l| l.id == "cvep-speller").unwrap();
        assert_eq!(speller.pages.len(), 1);
        let targets = &speller.pages[0].targets;
        assert_eq!(targets.len(), 31);
        for c in 'A'..='Z' {
            assert!(targets
                .iter()
                .any(|t| t.action == SsvepAction::Type { text: c.to_string() }));
        }
        let lags = speller.lags_or(&CvepConfig::default()).unwrap();
        // Neighbours, including the last and the first around the code, are
        // at least two bits apart.
        let n = CvepConfig::default().code.len();
        assert!(lags.windows(2).all(|w| w[1] - w[0] >= 2));
        assert!(n - lags[30] + lags[0] >= 2);
    }

    #[test]
    fn speller_reaches_every_letter_and_comes_back() {
        let speller = builtin_layouts().into_iter().find(|l| l.id == "speller").unwrap();
        let mut typed = String::new();
        for t in &speller.pages[0].targets {
            if let Some(p) = t.goto.filter(|&p| p > 0) {
                for inner in &speller.pages[p].targets {
                    if let SsvepAction::Type { text } = &inner.action {
                        typed.push_str(text);
                    }
                    assert_eq!(inner.goto, Some(0), "{} does not return home", inner.label);
                }
            }
        }
        for c in 'A'..='Z' {
            assert!(typed.contains(c), "{c} cannot be typed");
        }
        assert!(typed.contains(' '));
        assert!(speller.pages.iter().all(|p| p.targets.len() == 7));
    }

    #[test]
    fn user_layouts_are_checked() {
        let settings = SsvepSettings::default();
        let detector = &settings.detector;
        let mine = |id: &str| SsvepLayout {
            id: id.into(),
            name: "Mine".into(),
            paradigm: Paradigm::Ssvep,
            lags: None,
            frequencies: None,
            pages: vec![SsvepPage {
                targets: vec![plain("Lights"), plain("Music"), plain("Help")],
            }],
            builtin: false,
        };
        assert!(settings.validate_layouts(&[mine("home")]).is_ok());
        assert_eq!(mine("home").frequencies_or(detector).unwrap(), vec![8.0, 9.0, 10.0]);
        assert!(settings.validate_layouts(&[mine("speller")]).is_err());
        assert!(settings.validate_layouts(&[mine("a"), mine("a")]).is_err());
        let mut code_based = mine("c");
        code_based.paradigm = Paradigm::Cvep;
        assert_eq!(code_based.lags_or(&settings.cvep).unwrap(), vec![0, 21, 42]);

        let mut bad = mine("x");
        bad.pages[0].targets[0].goto = Some(3);
        assert!(bad.frequencies_or(detector).is_err());

        let mut too_many = mine("y");
        too_many.frequencies = Some(vec![8.0, 9.0]);
        assert!(too_many.frequencies_or(detector).is_err());
    }
}
