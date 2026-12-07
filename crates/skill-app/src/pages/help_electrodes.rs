// SPDX-License-Identifier: GPL-3.0-only
//! Help → Electrodes: where the device's electrodes sit on the head, seen
//! from above (nose up), each lit by its live contact quality, with the
//! placement tips. Positions are the 10-10 system's (MNE's standard
//! montage) projected from the top of the head: 0 at Cz, about 1 at the
//! head's rim (T7, T8, Fpz, Oz), a little beyond for the ear and mastoid
//! sites (TP9, A1, M1).

use threers::ui::environment::Token;
use threers::ui::view::{hstack, inset_group, text};
use threers::ui::{Role, Semantics};

use crate::i18n::t;
use crate::widgets::{self, El, color, note_el, small_el, warn_el};

/// (label, x, y): right of centre is +x, the front (nose) is −y.
const POSITIONS: [(&str, f32, f32); 92] = [
    ("A1", -1.3, 0.083),
    ("A2", 1.3, 0.084),
    ("AF1", -0.129, -0.704),
    ("AF10", 0.645, -1.07),
    ("AF2", 0.14, -0.704),
    ("AF3", -0.255, -0.734),
    ("AF4", 0.269, -0.731),
    ("AF5", -0.38, -0.779),
    ("AF6", 0.389, -0.78),
    ("AF7", -0.512, -0.83),
    ("AF8", 0.519, -0.833),
    ("AF9", -0.626, -1.08),
    ("AFz", 0.003, -0.7),
    ("C1", -0.204, -0.056),
    ("C2", 0.215, -0.059),
    ("C3", -0.417, -0.054),
    ("C4", 0.431, -0.059),
    ("C5", -0.639, -0.05),
    ("C6", 0.655, -0.056),
    ("CP1", -0.195, 0.151),
    ("CP2", 0.212, 0.15),
    ("CP3", -0.399, 0.17),
    ("CP4", 0.417, 0.166),
    ("CP5", -0.615, 0.205),
    ("CP6", 0.634, 0.199),
    ("CPz", 0.003, 0.146),
    ("Cz", 0.003, -0.057),
    ("F1", -0.173, -0.484),
    ("F10", 0.964, -0.828),
    ("F2", 0.186, -0.489),
    ("F3", -0.349, -0.51),
    ("F4", 0.362, -0.519),
    ("F5", -0.527, -0.557),
    ("F6", 0.549, -0.562),
    ("F7", -0.712, -0.635),
    ("F8", 0.727, -0.64),
    ("F9", -0.95, -0.838),
    ("FC1", -0.199, -0.269),
    ("FC2", 0.205, -0.274),
    ("FC3", -0.401, -0.285),
    ("FC4", 0.414, -0.29),
    ("FC5", -0.62, -0.311),
    ("FC6", 0.632, -0.316),
    ("FCz", 0.003, -0.265),
    ("Fp1", -0.261, -0.925),
    ("Fp2", 0.265, -0.927),
    ("Fpz", 0.003, -0.929),
    ("FT10", 1.18, -0.48),
    ("FT7", -0.859, -0.364),
    ("FT8", 0.862, -0.372),
    ("FT9", -1.18, -0.484),
    ("Fz", 0.003, -0.479),
    ("Iz", 0.001, 1.05),
    ("M1", -1.3, 0.397),
    ("M2", 1.3, 0.399),
    ("O1", -0.25, 0.79),
    ("O2", 0.256, 0.787),
    ("Oz", 0.003, 0.785),
    ("P1", -0.169, 0.357),
    ("P10", 0.96, 0.705),
    ("P2", 0.187, 0.352),
    ("P3", -0.346, 0.385),
    ("P4", 0.361, 0.379),
    ("P5", -0.52, 0.436),
    ("P6", 0.527, 0.434),
    ("P7", -0.705, 0.521),
    ("P8", 0.711, 0.516),
    ("P9", -0.956, 0.706),
    ("PO1", -0.13, 0.562),
    ("PO10", 0.661, 0.936),
    ("PO2", 0.137, 0.562),
    ("PO3", -0.262, 0.585),
    ("PO4", 0.269, 0.587),
    ("PO5", -0.384, 0.63),
    ("PO6", 0.395, 0.627),
    ("PO7", -0.495, 0.701),
    ("PO8", 0.502, 0.7),
    ("PO9", -0.659, 0.938),
    ("POz", 0.003, 0.552),
    ("Pz", 0.003, 0.349),
    ("T10", 1.25, -0.054),
    ("T3", -0.906, -0.043),
    ("T4", 0.911, -0.054),
    ("T5", -0.705, 0.521),
    ("T6", 0.711, 0.516),
    ("T7", -0.906, -0.043),
    ("T8", 0.911, -0.054),
    ("T9", -1.25, -0.061),
    ("TP10", 1.18, 0.367),
    ("TP7", -0.865, 0.266),
    ("TP8", 0.871, 0.26),
    ("TP9", -1.17, 0.364),
];

/// Where `label` sits, by its 10-10 name (any case: `FP1` is `Fp1`).
pub fn position(label: &str) -> Option<(f32, f32)> {
    POSITIONS
        .iter()
        .find(|(n, _, _)| n.eq_ignore_ascii_case(label.trim()))
        .map(|&(_, x, y)| (x, y))
}

/// What the tab shows: each electrode and its quality (`good`, `fair`,
/// `poor`, `no_signal`), and whether a device is connected.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub electrodes: Vec<(String, String)>,
    pub connected: bool,
    /// The connected device's kind (`muse`, `mw75`, …).
    pub kind: String,
}

/// The connected device's electrodes; without one, a Muse's, unlit.
pub fn model(status: Option<&skill_daemon_common::StatusResponse>) -> Model {
    match status.filter(|s| !s.channel_names.is_empty() && matches!(s.state.as_str(), "connected" | "streaming")) {
        Some(s) => Model {
            electrodes: s
                .channel_names
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    (
                        n.clone(),
                        s.channel_quality.get(i).cloned().unwrap_or_else(|| "no_signal".into()),
                    )
                })
                .collect(),
            connected: true,
            kind: s.device_kind.clone(),
        },
        None => Model {
            electrodes: ["TP9", "AF7", "AF8", "TP10"]
                .map(|n| (n.to_string(), "no_signal".to_string()))
                .to_vec(),
            connected: false,
            kind: "muse".into(),
        },
    }
}

/// Text that reads on `bg`: near black on a light colour, white on a dark one.
fn ink_on(bg: threers::ui::Rgba) -> &'static str {
    let lum = 0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2];
    if lum > 0.35 { "#111114" } else { "#ffffff" }
}

/// A quality's colour.
pub(crate) fn tone(quality: &str) -> threers::ui::Rgba {
    match quality {
        "good" => color::GOOD(),
        "fair" => color::WARN(),
        "poor" => color::BAD(),
        _ => color::TRACK(),
    }
}

/// A quality in words (`electrode.quality.*`).
fn quality_name(quality: &str) -> String {
    match quality {
        "good" | "fair" | "poor" | "no_signal" => t(&format!("electrode.quality.{quality}")),
        other => other.replace('_', " "),
    }
}

/// The head from above, `size` pixels square, each electrode on it in its
/// quality's colour; and the electrodes with no place on it.
pub fn head(electrodes: &[(String, String)], size: f32) -> (El, Vec<String>) {
    let k = size / 340.0;
    let radius = 120.0 * k;
    let centre = size / 2.0;
    // A head seen from above keeps its left on the left in every language:
    // where the layout is mirrored (right to left), it is drawn mirrored so
    // the mirroring puts it back.
    let flip = if crate::i18n::direction() == threers::ui::environment::LayoutDirection::RightToLeft {
        -1.0
    } else {
        1.0
    };
    let placed = |x: f32, y: f32, css: &str| El::div(&format!("position: absolute; left: {x}px; top: {y}px; {css}"));
    let side = |key: &str, x: f32, y: f32| {
        placed(x, y, "font-size: 10px; font-weight: 700")
            .foreground(Token::SecondaryText)
            .text(if key.is_empty() { String::new() } else { t(key) })
    };
    let (left, right) = if flip < 0.0 {
        ("electrode.right", "electrode.left")
    } else {
        ("electrode.left", "electrode.right")
    };
    let mut head = vec![
        placed(
            centre - radius,
            centre - radius,
            &format!(
                "width: {d}px; height: {d}px; border-radius: {radius}px",
                d = 2.0 * radius
            ),
        )
        .border(Token::SecondaryText, 2.0)
        .semantics(Semantics::new(Role::Image).label(t("electrode.title"))),
        // The nose and the four sides, named.
        placed(centre - 6.0, centre - radius - 24.0, "font-size: 14px")
            .foreground(Token::SecondaryText)
            .text("▲"),
        // (a small head: the nose says which way is front)
        side(if size >= 300.0 { "electrode.front" } else { "" }, centre - 24.0, 4.0),
        side("electrode.back", centre - 20.0, size - 18.0),
        side(left, 0.0, centre - 8.0),
        side(right, size - 44.0 * k.max(0.7), centre - 8.0),
    ];
    let mut unplaced = vec![];
    let dot = (34.0 * k).max(22.0);
    for (name, quality) in electrodes {
        let Some((x, y)) = position(name) else {
            unplaced.push(name.clone());
            continue;
        };
        head.push(
            placed(
                centre + flip * x * radius - dot / 2.0,
                centre + y * radius - dot / 2.0,
                &format!(
                    "width: {dot}px; height: {dot}px; border-radius: {r}px; display: flex; align-items: center; justify-content: center",
                    r = dot / 2.0
                ),
            )
            .fixed_color("background", &widgets::css_rgba(tone(quality)))
            // (dark on a light colour, light on a dark one: readable on each)
            .fixed_color("color", ink_on(tone(quality)))
            .child(text(name.as_str()).css(&format!("font-size: {}px", (10.0 * k).max(8.0))).bold())
            .semantics(Semantics::new(Role::Status).label(name.as_str()).value(quality_name(quality))),
        );
    }
    let el = El::div(&format!(
        "position: relative; width: {size}px; height: {size}px; flex-shrink: 0"
    ))
    .children(head);
    (el, unplaced)
}

/// The head from above, the electrodes on it; the legend; the tips; what
/// each electrode is for, where there are words for it.
pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];
    if !m.connected {
        els.push(warn_el(t("electrode.notConnected")));
    }
    let (flat, unplaced) = head(&m.electrodes, 340.0);
    // In 3D where the model is there (turned by dragging), else from above.
    let coloured = m.electrodes.iter().map(|(n, q)| (n.clone(), tone(q))).collect();
    let names: Vec<String> = m.electrodes.iter().map(|(n, _)| n.clone()).collect();
    let fit = super::head3d::fit(&m.kind, &names);
    let head = super::head3d::view(t("electrode.title"), fit, coloured, 340.0, super::head3d::angle()).unwrap_or(flat);
    // The legend.
    let legend = hstack(
        widgets::Space::L,
        ["good", "fair", "poor", "no_signal"].map(|q| {
            hstack(
                widgets::Space::S,
                [
                    El::div("width: 10px; height: 10px; border-radius: 5px")
                        .fixed_color("background", &widgets::css_rgba(tone(q))),
                    small_el(quality_name(q)),
                ],
            )
        }),
    );
    let mut guide = vec![head, legend];
    if !unplaced.is_empty() {
        guide.push(small_el(unplaced.join(" · ")));
    }
    els.push(inset_group(t("electrode.title"), guide));
    els.push(inset_group(
        t("electrode.tipsTitle"),
        (1..=4).map(|i| note_el(format!("• {}", t(&format!("electrode.tip{i}"))), Token::Text)),
    ));
    // What each electrode is for, where its words exist (`electrode.about.TP9`).
    let about: Vec<El> = m
        .electrodes
        .iter()
        .filter_map(|(n, _)| {
            let key = format!("electrode.about.{n}");
            skill_i18n::lookup("en", &key).map(|_| {
                hstack(
                    widgets::Space::M,
                    [
                        text(n.as_str()).bold().css("width: 48px; flex-shrink: 0"),
                        small_el(t(&key)),
                    ],
                )
            })
        })
        .collect();
    if !about.is_empty() {
        els.push(inset_group(t("electrode.aboutTitle"), about));
    }
    els
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 10-10 sites sit where a head has them: Cz in the middle, the
    /// front up, left left, the ear sites outside the rim.
    #[test]
    fn positions_are_where_the_head_has_them() {
        let (cx, cy) = position("Cz").unwrap();
        assert!(cx.abs() < 0.05 && cy.abs() < 0.1);
        assert!(
            position("Fz").unwrap().1 < cy && position("Pz").unwrap().1 > cy,
            "front up"
        );
        assert!(position("T7").unwrap().0 < -0.8 && position("T8").unwrap().0 > 0.8);
        assert!(position("TP9").unwrap().0 < -1.0, "behind the ear, past the rim");
        assert_eq!(position("FP1"), position("Fp1"), "any case");
        assert!(position("CH1").is_none());
    }

    /// The tab builds and lays out (its styles parse), connected or not.
    #[test]
    fn the_tab_builds_and_lays_out() {
        crate::i18n::set_language("en");
        let connected = skill_daemon_common::StatusResponse {
            state: "connected".into(),
            channel_names: vec!["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into(), "CH5".into()],
            channel_quality: vec!["good".into(), "fair".into(), "poor".into(), "no_signal".into()],
            ..Default::default()
        };
        for status in [None, Some(&connected)] {
            let (mut ui, mut input) = (threers::ui::Ui::new(), threers::ui::input::Input::new());
            let root = ui.root();
            let mut v = threers::ui::view::View::new(&mut ui, root, "");
            v.update(&mut ui, &mut input, view(&model(status)));
            ui.layout(900.0, 900.0, &mut threers::ui::FixedWidthText(7.0));
        }
    }

    #[test]
    fn a_connected_device_shows_its_own_electrodes_lit() {
        let mut s = skill_daemon_common::StatusResponse {
            state: "connected".into(),
            channel_names: vec!["Fp1".into(), "Fp2".into()],
            channel_quality: vec!["good".into(), "poor".into()],
            ..Default::default()
        };
        let m = model(Some(&s));
        assert!(m.connected);
        assert_eq!(
            m.electrodes,
            [("Fp1".into(), "good".into()), ("Fp2".into(), "poor".into())]
        );
        s.state = "disconnected".into();
        let m = model(Some(&s));
        assert!(!m.connected);
        assert_eq!(m.electrodes.len(), 4, "a Muse's, unlit");
        assert!(m.electrodes.iter().all(|(_, q)| q == "no_signal"));
    }
}
