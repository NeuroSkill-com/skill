// SPDX-License-Identifier: GPL-3.0-only
//! The pieces every page is built from, in the web app's dark theme: page
//! titles, cards, label/value rows, status lights, buttons, progress bars.

use threers::style;
use threers::ui::{NodeId, Rgba, Style, Ui};

use crate::i18n::t;
use crate::pages::Action;

/// The colours, in the theme in use: the web app's dark and light tokens
/// (its `app.css`). Read when a page is drawn, so a change of theme takes
/// once the window is drawn again ([`set_light`]).
#[allow(non_snake_case)]
pub mod color {
    use super::Rgba;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const fn hex(v: u32) -> Rgba {
        [
            ((v >> 16) & 0xff) as f32 / 255.0,
            ((v >> 8) & 0xff) as f32 / 255.0,
            (v & 0xff) as f32 / 255.0,
            1.0,
        ]
    }

    struct Palette {
        background: Rgba,
        sidebar: Rgba,
        card: Rgba,
        track: Rgba,
        border: Rgba,
        foreground: Rgba,
        muted: Rgba,
        good: Rgba,
        warn: Rgba,
        bad: Rgba,
        blue: Rgba,
        hover: Rgba,
        on_accent: Rgba,
    }

    const DARK: Palette = Palette {
        background: hex(0x18181a),
        sidebar: hex(0x1f1f22),
        card: hex(0x232326),
        track: hex(0x38383b),
        border: [1.0, 1.0, 1.0, 0.1],
        foreground: hex(0xf5f5f7),
        muted: hex(0xa6a6ab),
        good: hex(0x30d158),
        warn: hex(0xff9f0a),
        bad: hex(0xff6259),
        blue: hex(0x0a84ff),
        hover: hex(0x2d2d31),
        on_accent: hex(0xffffff),
    };

    const LIGHT: Palette = Palette {
        // Cards are white on a page a shade darker, so they stand off it.
        background: hex(0xf5f5f7),
        sidebar: hex(0xfbfbfd),
        card: hex(0xffffff),
        track: hex(0xe8e8ed),
        border: [0.0, 0.0, 0.0, 0.1],
        foreground: hex(0x1d1d1f),
        muted: hex(0x5f5f64),
        good: hex(0x11692f),
        warn: hex(0x974405),
        bad: hex(0xc10013),
        blue: hex(0x0066cc),
        hover: hex(0xededf0),
        on_accent: hex(0xffffff),
    };

    /// The accent colours offered (the web app's presets; violet, the
    /// default, as this app has always drawn it): an id (as the daemon keeps
    /// it, `/v1/ui/accent-color`), the colour, and it under the pointer.
    pub const ACCENTS: [(&str, Rgba, Rgba); 8] = [
        ("violet", hex(0x7c3aed), hex(0x6d28d9)),
        ("indigo", hex(0x4f39f6), hex(0x432dd7)),
        ("blue", hex(0x165dfc), hex(0x1447e6)),
        ("sky", hex(0x0084d1), hex(0x0069a8)),
        ("teal", hex(0x009b8b), hex(0x007b6f)),
        ("emerald", hex(0x009965), hex(0x007a55)),
        ("rose", hex(0xec003f), hex(0xc70036)),
        ("pink", hex(0xe60076), hex(0xc6005c)),
    ];

    static IS_LIGHT: AtomicBool = AtomicBool::new(false);
    static HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);

    /// Stronger borders and text from now on (Appearance → High contrast).
    pub fn set_high_contrast(on: bool) {
        HIGH_CONTRAST.store(on, Ordering::Relaxed);
    }

    static GLASS: AtomicBool = AtomicBool::new(false);

    static GLASS_ABLE: AtomicBool = AtomicBool::new(false);

    /// Frosted glass: the window's backgrounds see-through (`alpha` of
    /// them) over the system's blur of what is behind it, as asked for
    /// (Appearance → Glass). Not with high contrast.
    pub fn set_glass(on: bool) {
        GLASS.store(on, Ordering::Relaxed);
    }

    /// Whether the windows can be glass here (a Mac not asked for less
    /// transparency, a window that can be see-through).
    pub fn set_glass_able(able: bool) {
        GLASS_ABLE.store(able, Ordering::Relaxed);
    }

    pub fn glass_able() -> bool {
        GLASS_ABLE.load(Ordering::Relaxed)
    }

    pub fn is_glass() -> bool {
        GLASS.load(Ordering::Relaxed) && glass_able() && !is_high_contrast()
    }

    fn see_through(mut c: Rgba, alpha: f32) -> Rgba {
        if is_glass() {
            c[3] = alpha;
        }
        c
    }

    pub fn is_high_contrast() -> bool {
        HIGH_CONTRAST.load(Ordering::Relaxed)
    }

    /// `normal`, or in high contrast `strong`.
    fn contrast(normal: Rgba, strong: Rgba) -> Rgba {
        if is_high_contrast() { strong } else { normal }
    }
    static ACCENT_AT: AtomicUsize = AtomicUsize::new(0);

    /// Uses the accent `id` (one of [`ACCENTS`]) from now on; `false` (and
    /// no change) for one that is not there.
    pub fn set_accent(id: &str) -> bool {
        let Some(i) = ACCENTS.iter().position(|(a, _, _)| *a == id) else {
            return false;
        };
        ACCENT_AT.store(i, Ordering::Relaxed);
        true
    }

    /// The accent in use, by id.
    pub fn accent() -> &'static str {
        ACCENTS[ACCENT_AT.load(Ordering::Relaxed) % ACCENTS.len()].0
    }

    fn accent_colours() -> (Rgba, Rgba) {
        let (_, c, hover) = ACCENTS[ACCENT_AT.load(Ordering::Relaxed) % ACCENTS.len()];
        (c, hover)
    }

    /// Draws in the light theme from now on (`false`: the dark).
    pub fn set_light(light: bool) {
        IS_LIGHT.store(light, Ordering::Relaxed);
    }

    /// Whether the light theme is in use.
    pub fn is_light() -> bool {
        IS_LIGHT.load(Ordering::Relaxed)
    }

    fn p() -> &'static Palette {
        if is_light() { &LIGHT } else { &DARK }
    }

    pub fn BACKGROUND() -> Rgba {
        see_through(of_accent(p().background), 0.42)
    }
    pub fn SIDEBAR() -> Rgba {
        see_through(of_accent(p().sidebar), 0.3)
    }
    pub fn CARD() -> Rgba {
        see_through(of_accent(p().card), if is_light() { 0.78 } else { 0.7 })
    }
    pub fn TRACK() -> Rgba {
        let strong = if is_light() { hex(0xb4b4c0) } else { hex(0x4a4a64) };
        contrast(of_accent(p().track), strong)
    }
    pub fn BORDER() -> Rgba {
        let strong = if is_light() {
            [0.0, 0.0, 0.0, 0.55]
        } else {
            [1.0, 1.0, 1.0, 0.5]
        };
        contrast(p().border, strong)
    }
    pub fn FOREGROUND() -> Rgba {
        p().foreground
    }
    pub fn MUTED() -> Rgba {
        let strong = if is_light() { hex(0x2e2e33) } else { hex(0xdedede) };
        contrast(p().muted, strong)
    }
    pub fn GOOD() -> Rgba {
        p().good
    }
    pub fn WARN() -> Rgba {
        p().warn
    }
    pub fn BAD() -> Rgba {
        p().bad
    }
    pub fn BLUE() -> Rgba {
        p().blue
    }
    /// The accent as a fill: darkened until white reads on it, 4.5:1, at
    /// its lightest (it is drawn with a little light on it from above).
    pub fn ACCENT() -> Rgba {
        fill_of(accent_colours().0)
    }

    /// `c` as a fill white reads on.
    pub fn fill(c: Rgba) -> Rgba {
        fill_of(c)
    }

    pub(super) fn fill_of(mut c: Rgba) -> Rgba {
        for _ in 0..20 {
            let lit = [0, 1, 2, 3].map(|i| c[i] * 0.91 + 0.09);
            if ratio(lit, hex(0xffffff)) >= 4.5 {
                break;
            }
            for v in &mut c[..3] {
                *v *= 0.96;
            }
        }
        c
    }

    /// OKLab's lightness, chroma and hue (radians) of `c`.
    fn oklch(c: Rgba) -> (f32, f32, f32) {
        let f = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (f(c[0]), f(c[1]), f(c[2]));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let k = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        (
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a.hypot(k),
            k.atan2(a),
        )
    }

    /// The colour of that lightness and hue, as near `chroma` as a screen
    /// shows.
    fn from_oklch(l: f32, chroma: f32, hue: f32) -> Rgba {
        let mut c = chroma;
        loop {
            let (a, k) = (c * hue.cos(), c * hue.sin());
            let lms = [
                l + 0.396_337_78 * a + 0.215_803_76 * k,
                l - 0.105_561_346 * a - 0.063_854_17 * k,
                l - 0.089_484_18 * a - 1.291_485_5 * k,
            ]
            .map(|v| v * v * v);
            let rgb = [
                4.076_741_7 * lms[0] - 3.307_711_6 * lms[1] + 0.230_969_94 * lms[2],
                -1.268_438 * lms[0] + 2.609_757_4 * lms[1] - 0.341_319_4 * lms[2],
                -0.004_196_086_3 * lms[0] - 0.703_418_6 * lms[1] + 1.707_614_7 * lms[2],
            ];
            if c <= 0.0 || rgb.iter().all(|v| (-0.0005..=1.0005).contains(v)) {
                let [r, g, b] = rgb.map(|v| {
                    let v = v.clamp(0.0, 1.0);
                    if v <= 0.003_130_8 {
                        v * 12.92
                    } else {
                        1.055 * v.powf(1.0 / 2.4) - 0.055
                    }
                });
                return [r, g, b, 1.0];
            }
            c -= 0.004;
        }
    }

    /// A neutral with the accent's hue in what little colour it has.
    fn of_accent(c: Rgba) -> Rgba {
        tinted(c, accent_colours().0)
    }

    fn tinted(c: Rgba, accent: Rgba) -> Rgba {
        let (l, chroma, was) = oklch(c);
        let hue = oklch(accent).2;
        // As made, they are of a violet grey; the further round from it, the
        // less: as much of red or green reads as a colour of its own.
        let away = (1.0 - (hue - was).cos()) / 2.0;
        from_oklch(l, chroma * (1.0 - 0.6 * away.sqrt()), hue)
    }

    /// A card, and a step of the ramp on it, with `accent` in a theme.
    #[cfg(test)]
    pub(super) fn on_card(accent: Rgba, light: bool, step: usize) -> (Rgba, Rgba) {
        let card = if light { LIGHT.card } else { DARK.card };
        (tinted(card, accent), ramp_of(accent, light, step))
    }

    /// What text is drawn on, for `accent` in a theme: the page, a card, what
    /// is chosen ([`CHOSEN`](super::CHOSEN)); then the text: plain, muted, and
    /// what went well, wants care, went wrong.
    #[cfg(test)]
    pub(super) fn text_on(accent: Rgba, light: bool) -> ([Rgba; 3], [Rgba; 5]) {
        let p = if light { &LIGHT } else { &DARK };
        let (page, card) = (tinted(p.background, accent), tinted(p.card, accent));
        let fill = fill_of(accent);
        let chosen = [0, 1, 2, 3].map(|i| fill[i] * 0.14 + card[i] * 0.86);
        ([page, card, chosen], [p.foreground, p.muted, p.good, p.warn, p.bad])
    }

    #[cfg(test)]
    pub(super) fn dark_metrics() -> impl Iterator<Item = (&'static str, Rgba)> {
        METRICS.iter().map(|(k, _, dark)| (*k, hex(*dark)))
    }

    /// `c` moved towards black (white, in the dark theme) until it stands
    /// out `least`:1 from a card.
    fn legible(mut c: Rgba, least: f32) -> Rgba {
        let to = if is_light() { 0.0 } else { 1.0 };
        for _ in 0..40 {
            if ratio(c, CARD()) >= least {
                break;
            }
            for v in &mut c[..3] {
                *v += (to - *v) * 0.04;
            }
        }
        c
    }

    /// The scores' colours, light and dark: one hue each, the same wherever
    /// the score is drawn. Their order is what keeps neighbours apart for
    /// colour-blind eyes (checked in both themes: worst ΔE 9.0 and 8.4
    /// simulated, 17.5 and 19.3 not; each 3:1 on a card); no colour here is a status's.
    const METRICS: [(&str, u32, u32); 7] = [
        ("focus", 0x2a78d6, 0x3987e5),
        ("relaxation", 0xd95926, 0xd95926),
        ("engagement", 0x14976b, 0x199e70),
        ("meditation", 0xb07800, 0xc98500),
        ("mood", 0xd9608f, 0xd55181),
        ("cognitive_load", 0x007000, 0x008300),
        ("drowsiness", 0x5a45d0, 0x9085e9),
    ];

    /// Score or band `key`'s colour (as the daemon names it); the accent
    /// for what has none of its own.
    pub fn METRIC(key: &str) -> Rgba {
        let key = match key {
            "med" => "meditation",
            "cog" => "cognitive_load",
            "drow" | "drowse" => "drowsiness",
            "rd" => "rel_delta",
            "rt" => "rel_theta",
            "ra" => "rel_alpha",
            "rb" => "rel_beta",
            "rg" => "rel_gamma",
            k => k,
        };
        const BANDS: [&str; 5] = ["rel_delta", "rel_theta", "rel_alpha", "rel_beta", "rel_gamma"];
        if let Some(i) = BANDS.iter().position(|b| *b == key) {
            return RAMP(i);
        }
        let Some((_, light, dark)) = METRICS.iter().find(|(k, _, _)| *k == key) else {
            return ACCENT_TEXT();
        };
        let c = hex(if is_light() { *light } else { *dark });
        if is_high_contrast() { legible(c, 4.5) } else { c }
    }

    /// Step `i` of five in the accent's hue, for what has an order (the
    /// bands, slow to fast): further along, further from the card.
    pub fn RAMP(i: usize) -> Rgba {
        ramp_of(accent_colours().0, is_light(), i)
    }

    fn ramp_of(accent: Rgba, light: bool, i: usize) -> Rgba {
        let (_, chroma, hue) = oklch(accent);
        let k = i.min(4) as f32;
        let l = if light { 0.72 - 0.095 * k } else { 0.48 + 0.095 * k };
        from_oklch(l, chroma.min(0.17), hue)
    }
    /// The accent as text: lightened (darkened, in the light theme) until
    /// it stands out 4.5:1 (WCAG AA) from a card.
    pub fn ACCENT_TEXT() -> Rgba {
        let to = if is_light() { 0.0 } else { 1.0 };
        let mut c = ACCENT();
        for _ in 0..20 {
            if ratio(c, CARD()) >= 5.2 {
                break;
            }
            for v in &mut c[..3] {
                *v += (to - *v) * 0.08;
            }
        }
        c
    }
    /// The WCAG contrast of two opaque colours.
    pub(super) fn ratio(a: Rgba, b: Rgba) -> f32 {
        let l = |c: Rgba| {
            let f = |v: f32| {
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
        };
        let (a, b) = (l(a), l(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    /// A row or card under the pointer.
    pub fn HOVER() -> Rgba {
        of_accent(p().hover)
    }
    /// The palette as threers' tokens, for its own controls and charts (a
    /// text field, a toggle, a chart's line): they follow the theme, the
    /// accent and the contrast as the app's own widgets do. One set for both
    /// appearances: the app picks which it draws.
    pub fn tokens() -> threers::ui::environment::Tokens {
        let set = threers::ui::environment::TokenSet {
            background: BACKGROUND(),
            surface: CARD(),
            raised: CARD(),
            text: FOREGROUND(),
            secondary_text: MUTED(),
            border: BORDER(),
            separator: TRACK(),
            accent: ACCENT(),
            on_accent: ON_ACCENT(),
            hover: HOVER(),
            destructive: BAD(),
            destructive_fill: BAD(),
            success: GOOD(),
            focus: ACCENT_TEXT(),
            prominent: PROMINENT(),
            on_prominent: ON_PROMINENT(),
            warning: WARN(),
        };
        threers::ui::environment::Tokens { light: set, dark: set }
    }

    /// Text on a coloured surface (a lit electrode, a badge).
    pub fn ON_ACCENT() -> Rgba {
        p().on_accent
    }

    /// The default button, as the Mac draws it: in the accent.
    pub fn PROMINENT() -> Rgba {
        ACCENT()
    }

    /// A default button's label.
    pub fn ON_PROMINENT() -> Rgba {
        ON_ACCENT()
    }
}

/// A small icon that does `action` (the title bar's, a list's +): `markup`
/// as [`threers::ui::view::icon`]'s, named `label` (its tooltip too).
pub fn icon_button(markup: &str, label: &str, action: Action) -> El {
    use threers::ui::environment::Token;
    threers::ui::view::icon(markup, 18.0, 1.8)
        .foreground(Token::SecondaryText)
        .padding(6.0)
        .corner_radius(7.0)
        .css("cursor: pointer")
        .hover("background: var(--hover)")
        .help(label)
        .semantics(threers::ui::Semantics::new(threers::ui::Role::Button).label(label))
        .on_click(move |s: &mut crate::shell::Shell, _| s.perform(action.clone()))
}

/// Where see-through colours mix: as CSS mixes them (the encoded values),
/// so washes and tints look as they did in the web app.
pub const BLEND: threers::overlay::BlendSpace = threers::overlay::BlendSpace::Srgb;

/// The UI painted at 1×, `w` × `h`, as RGBA (for a picture), mixed as the
/// window mixes ([`BLEND`]).
pub fn picture(ui: &Ui, w: u32, h: u32) -> Vec<u8> {
    threers::ui::paint_to_rgba_in(ui, 1.0, w, h, BLEND)
}

/// The app's typeface, on every system: Inter (SIL Open Font License, see
/// `assets/fonts`), made to be read on a screen, in its weights and optical
/// sizes. Behind it the system's faces for what it lacks (other scripts,
/// symbols, emoji). Process-wide; before the first painter is made.
pub fn use_app_font() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Err(e) = threers::CaptionFont::set_ui(include_bytes!("../assets/fonts/Inter.ttf")) {
            log::warn!("the app's font: {e:?}");
        }
        // Right behind it, another of the system's: letters it lacks come
        // from one face, not from a script's.
        const SYSTEM: &[&str] = &[
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ];
        let _ = SYSTEM
            .iter()
            .find(|p| threers::CaptionFont::add_ui_fallback_file(p).is_ok());
        threers::CaptionFont::use_color_emoji();
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Idle,
}

impl Tone {
    pub fn color(self) -> Rgba {
        match self {
            Tone::Good => color::GOOD(),
            Tone::Warn => color::WARN(),
            Tone::Bad => color::BAD(),
            Tone::Idle => color::MUTED(),
        }
    }
}

pub fn dot_style(tone: Tone) -> Style {
    style! { width: 8px; height: 8px; border-radius: 4px; background: {tone.color()}; flex-shrink: 0; }
}

/// Text in its own box, styled.
pub fn text(ui: &mut Ui, parent: NodeId, s: impl Into<String>, style: Style) -> NodeId {
    let b = ui.add_box(parent, style);
    ui.add_text(b, s);
    b
}

use threers::ui::patch::Patch;
/// The spacing steps (threers': a 4-pixel grid), for every gap and padding.
pub use threers::ui::patch::Space;

/// A column of `parent`: its children one under another, `gap` apart.
pub fn vstack(ui: &mut Ui, parent: NodeId, gap: f32) -> NodeId {
    ui.add_box(parent, Patch::new().stack(gap).into())
}

/// threers' SwiftUI-style views (`threers::ui::view`), for the app: a
/// page described as `El`s whose presses do the app's [`Action`]s.
pub type El = threers::ui::view::El<crate::shell::Shell>;

/// What a kit view's press does: `action`, as a button's would.
pub fn act(action: Action) -> impl Fn(&mut crate::shell::Shell) + 'static {
    move |s| s.perform(action.clone())
}

/// Builds `els` under `parent`, a column 16 px apart (as a page's sections),
/// or makes what it built there before match them.
pub fn mount(
    ui: &mut Ui,
    input: &mut threers::ui::input::Input<crate::shell::Shell>,
    shell: &crate::shell::Shell,
    parent: NodeId,
    els: Vec<El>,
) -> NodeId {
    mount_in(
        ui,
        input,
        shell,
        parent,
        "display: flex; flex-direction: column; gap: 16px",
        els,
    )
}

/// Builds `els` under `parent` in a row, centred (a bar's pieces).
pub fn mount_row(
    ui: &mut Ui,
    input: &mut threers::ui::input::Input<crate::shell::Shell>,
    shell: &crate::shell::Shell,
    parent: NodeId,
    els: Vec<El>,
) -> NodeId {
    mount_in(
        ui,
        input,
        shell,
        parent,
        "display: flex; flex-direction: row; align-items: center; gap: 4px",
        els,
    )
}

/// Builds `els` under `parent` in a box styled `css`.
pub fn mount_in(
    ui: &mut Ui,
    input: &mut threers::ui::input::Input<crate::shell::Shell>,
    shell: &crate::shell::Shell,
    parent: NodeId,
    css: &str,
    els: Vec<El>,
) -> NodeId {
    use threers::ui::view::View;
    // What is there is brought up to date, not built anew: a poll's news
    // flickers nothing, and what the pointer is over stays so.
    let mut views = shell.views.borrow_mut();
    views.retain(|_, v| ui.contains(v.root()));
    let view = views
        .entry(parent)
        .or_insert_with(|| View::new(ui, parent, css).rebuilding_hosts());
    // With the shell: a field reads its text from it when it is built.
    view.update_with(ui, input, shell, els);
    view.root()
}

/// A setting's name over what it does (muted, wrapping),.
fn described(name: &str, description: &str) -> El {
    use threers::ui::environment::Token;
    use threers::ui::view::{HorizontalAlignment, text, vstack};
    let mut parts = vec![text(name).css("font-weight: 500").wraps()];
    if !description.is_empty() {
        parts.push(
            text(description)
                .css("font-size: 12px")
                .foreground(Token::SecondaryText)
                .wraps(),
        );
    }
    // As wide as its row: its description wraps there.
    vstack(Space::XXS, parts)
        .alignment(HorizontalAlignment::Leading)
        .css("align-self: stretch; min-width: 0")
}

/// The text of a description key, none for none (a setting without one).
pub fn t_opt(key: &str) -> String {
    if key.is_empty() { String::new() } else { t(key) }
}

/// Markdown drawn as rich text (the release notes, an answer), as a kit
/// view; known by its text, so other text there is drawn anew.
pub fn markdown_el(body: &str) -> El {
    let body = body.to_owned();
    drawn(format!("md:{}", hash_of(&body)), move |ui, node| {
        crate::markdown::render(ui, node, &body)
    })
    // In whatever language it is written.
    .reads_as_written()
}

/// Something drawn the old way (`draw(ui, box)`: a diagram, a chart) as a
/// kit view, known by `id`: other content there (another `id`) is drawn
/// anew.
pub fn drawn<R>(id: impl Into<String>, draw: impl Fn(&mut Ui, NodeId) -> R + 'static) -> El {
    threers::ui::view::El::host(id, move |ui, _, _, node| {
        draw(ui, node);
    })
    .css("display: flex; flex-direction: column; align-self: stretch; min-width: 0")
}

/// A short hash of `v`, to know a [`drawn`] view's content by.
pub fn hash_of(v: &impl std::hash::Hash) -> String {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    format!("{:x}", h.finish())
}

/// Secondary text that wraps.
pub fn muted_el(s: impl Into<String>) -> El {
    threers::ui::view::text(s)
        .css("font-size: 13px")
        .foreground(threers::ui::environment::Token::SecondaryText)
        .wraps()
}

/// Small wrapping text in the theme's `token`
/// colour.
pub fn note_el(s: impl Into<String>, token: threers::ui::environment::Token) -> El {
    threers::ui::view::text(s)
        .css("font-size: 12px")
        .foreground(token)
        .wraps()
}

/// What went wrong, in words.
pub fn error_el(said: impl Into<String>) -> El {
    threers::ui::view::text(said)
        .css("font-size: 13px")
        .foreground(threers::ui::environment::Token::Destructive)
        .wraps()
}

/// How something went, in words: done, or what went wrong.
pub fn said_el(ok: bool, said: &str) -> El {
    use threers::ui::environment::Token;
    threers::ui::view::text(said)
        .css("font-size: 13px")
        .foreground(if ok { Token::Success } else { Token::Destructive })
        .wraps()
}

/// The condition of a window narrower than `px`.
pub fn narrower_than(px: f32) -> threers::ui::states::When {
    threers::ui::states::When::default().max_width(px)
}

/// "Delete this?" in place: the question, Cancel, then the red `yes`.
pub fn confirm_el(question: &str, yes: &str, on_yes: Action, on_cancel: Action) -> El {
    threers::ui::view::confirmation(question, t("common.cancel"), yes, act(on_cancel), act(on_yes))
}

/// Small muted text that wraps (a detail, a hint, a status).
pub fn small_el(s: impl Into<String>) -> El {
    note_el(s, threers::ui::environment::Token::SecondaryText)
}

/// A caution, in an amber notice.
pub fn warn_el(s: impl Into<String>) -> El {
    threers::ui::view::callout(s, threers::ui::view::Tint::Warning)
}

/// A warning that a device is needed, and where to get one: the devices,
/// or a virtual one to try with.
pub fn connect_el(s: impl Into<String>) -> El {
    use crate::pages::{Route, settings};
    use threers::ui::view::button;
    threers::ui::view::vstack(
        Space::S,
        [
            warn_el(s),
            flow_el([
                button(settings::Tab::Devices.label(), |s: &mut crate::shell::Shell| {
                    s.settings_msg(settings::Msg::Tab(settings::Tab::Devices));
                    s.navigate(Route::Settings);
                }),
                button(Route::VirtualDevices.title(), |s: &mut crate::shell::Shell| {
                    s.navigate(Route::VirtualDevices);
                }),
            ]),
        ],
    )
    .alignment(threers::ui::view::HorizontalAlignment::Leading)
    .fill_width()
}

/// Three dots: what else there is.
pub const MORE_ICON: &str =
    r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#;

/// The accent with a little light on it, wherever it fills something; what
/// floats (menus) as glass.
pub fn set_fills(ui: &mut Ui) {
    use threers::ui::environment::Token;
    use threers::ui::fill::{Fill, Gradient};
    use threers::ui::material::Material;
    ui.set_token_fill(Token::Accent, Some(Fill::Gradient(Gradient::of(Token::Accent))));
    ui.set_token_fill(Token::Raised, Some(Fill::Glass(Material::Thick)));
}

/// The activity indicator (macOS's spokes), turning, `size` px, named
/// `label` for assistive technology.
pub fn spinner_el(label: impl Into<String>, size: f32) -> El {
    use threers::ui::indicators::{PlainKind, PlainStyle, progress_view};
    let label = label.into();
    El::host(format!("spinner:{label}:{size}"), move |ui, _, _, node| {
        progress_view(ui, node, &label, PlainStyle::new(PlainKind::Spokes).size(size), None);
    })
    .css(&format!("width: {size}px; height: {size}px; flex-shrink: 0"))
}

/// Something under way: a spinner and what it is (`Computing the layout…`).
pub fn busy_el(what: impl Into<String>) -> El {
    let what = what.into();
    threers::ui::view::hstack(Space::S, [spinner_el(what.clone(), 16.0), muted_el(what)])
        .vertical_alignment(threers::ui::view::VerticalAlignment::Center)
}

/// A bar sliding along while something is under way (how far unknown).
pub fn busy_bar_el(label: impl Into<String>) -> El {
    use threers::ui::indicators::{PlainKind, PlainStyle, progress_view};
    let label = label.into();
    El::host(format!("busybar:{label}"), move |ui, _, _, node| {
        progress_view(ui, node, &label, PlainStyle::new(PlainKind::Linear), None);
    })
    .css("align-self: stretch; display: flex; flex-direction: column")
    .fill_width()
}

/// Where what is being read will show.
pub fn loading_el() -> El {
    threers::ui::view::redacted(3, t("common.loading"))
}

/// The ground of a device photo's tile: the same light grey in every theme.
/// The photos are cut out on transparency, and the many black headsets need a
/// light ground to be seen in the dark theme.
pub const PHOTO_TILE: &str = "#f2f2f5";

/// A device photo (`crate::photos`) on its tile, `size` px square; `None`
/// when the app has no such photo.
pub fn photo_tile(file: &str, size: f32) -> Option<El> {
    let picture = crate::photos::image(file)?;
    Some(
        threers::ui::view::image(
            file,
            picture,
            &format!("width: {size}px; height: {size}px; object-fit: contain"),
        )
        .padding((size * 0.08).round())
        .corner_radius((size * 0.22).round())
        .fixed_color("background", PHOTO_TILE)
        .css("flex-shrink: 0"),
    )
}

/// What a list with nothing in it shows: `icon` (SVG markup), a title and
/// how to fill it.
pub fn empty_el(icon: &str, title: impl Into<String>, hint: impl Into<String>) -> El {
    threers::ui::view::empty_state(icon, title, hint, None)
}

/// `el`'s text in amber (a caution, a change for the worse): the one colour
/// the theme has no token for.
pub fn warn_tone(el: El) -> El {
    el.fixed_color("color", &css_rgba(color::WARN()))
}

/// `el`'s text in the accent, as near to it as reads on a card.
pub fn accent_text(el: El) -> El {
    el.fixed_color("color", &css_rgba(color::ACCENT_TEXT()))
}

/// `items` at the end of a row (Save, Cancel).
pub fn end_row_el(items: impl IntoIterator<Item = El>) -> El {
    use threers::ui::view::{hstack, spacer};
    hstack(Space::S, std::iter::once(spacer()).chain(items)).fill_width()
}

/// A muted `label` and its `value` at the end.
pub fn row_el(label: &str, value: &str) -> El {
    use threers::ui::view::{hstack, spacer, text};
    hstack(
        Space::M,
        [
            text(label)
                .css("flex-shrink: 0")
                .foreground(threers::ui::environment::Token::SecondaryText),
            spacer(),
            text(value).css("text-align: right").wraps(),
        ],
    )
    .css("font-size: 13px")
    .fill_width()
}

/// `items` in a row that wraps, the standard gap apart.
pub fn flow_el(items: impl IntoIterator<Item = El>) -> El {
    threers::ui::view::hstack(Space::S, items)
        .css("flex-wrap: wrap")
        .fill_width()
}

/// How far along, `fraction` from 0 to 1,.
pub fn progress_el(fraction: f32) -> El {
    threers::ui::view::progress_view(Some(fraction))
}

/// `values` as a line in metric `key`'s colour, as wide as its column.
pub fn trend_el(name: impl Into<String>, values: Vec<f32>, height: f32, key: &str) -> El {
    trend_between_el(name, values, height, key, None)
}

/// [`trend_el`] on the scale `range`, so that two can be compared.
pub fn trend_between_el(
    name: impl Into<String>,
    values: Vec<f32>,
    height: f32,
    key: &str,
    range: Option<(f32, f32)>,
) -> El {
    threers::ui::view::line_chart_in_color(name, values, height, &css_rgba(color::METRIC(key)), range)
}

/// What a chart runs from and to, in words beside it.
pub fn range_el((lo, hi): (f32, f32)) -> El {
    let n = |v: f32| crate::format::decimal(f64::from(v), if (hi - lo).abs() < 1.0 { 2 } else { 0 });
    let said = if n(lo) == n(hi) {
        n(lo)
    } else {
        format!("{} – {}", n(lo), n(hi))
    };
    threers::ui::view::text(said)
        .css("width: 76px; flex-shrink: 0; font-size: 11px; text-align: right")
        .foreground(threers::ui::environment::Token::SecondaryText)
}

/// The lowest and the highest of `values`, if there are any.
pub fn extent<'a>(values: impl IntoIterator<Item = &'a f32>) -> Option<(f32, f32)> {
    values.into_iter().fold(None, |e, &v| {
        Some(e.map_or((v, v), |(lo, hi): (f32, f32)| (lo.min(v), hi.max(v))))
    })
}

/// [`progress_el`] in `colour` (a metric's), on a track of its own shade.
pub fn meter_el(fraction: f32, colour: Rgba) -> El {
    let share = fraction.clamp(0.0, 1.0);
    let [r, g, b, _] = colour;
    El::div("align-self: stretch; height: 6px; border-radius: 3px; overflow: hidden")
        .fixed_color("background", &css_rgba([r, g, b, 0.2]))
        .semantics(
            threers::ui::Semantics::new(threers::ui::Role::ProgressBar)
                .value(format!("{:.0}%", share * 100.0))
                .range(0.0, 1.0, share),
        )
        .child(
            El::div(&format!("height: 6px; border-radius: 3px; width: {}%", share * 100.0))
                .fixed_color("background", &css_rgba(colour)),
        )
}

/// A card to choose: `content` framed, outlined in the accent when `on`
/// (an engine, a model, a profile, a preset); with `action`, lit under the
/// pointer and pressed to choose it. A radio named `name` to assistive
/// technology.
pub fn choice(content: El, name: impl Into<String>, on: bool, action: Option<Action>) -> El {
    use threers::ui::environment::Token;
    use threers::ui::view::Edge;
    use threers::ui::{Role, Semantics};
    content
        .padding_edges(Edge::Vertical, Space::S)
        .padding_edges(Edge::Horizontal, Space::M)
        .corner_radius(8.0)
        .border(if on { Token::AccentText } else { Token::Border }, 1.0)
        .when(on, |e| e.css(CHOSEN))
        .fill_width()
        .semantics(Semantics::new(Role::Radio).label(name.into()).checked(on))
        .when_some(action, |e, a| {
            e.css("cursor: pointer")
                .hover("background: var(--hover)")
                .on_click(move |s: &mut crate::shell::Shell, _| s.perform(a.clone()))
        })
}

/// What is chosen, washed in the accent.
pub const CHOSEN: &str = "background: color-mix(in srgb, var(--accent) 14%, var(--surface))";

/// A dot in `tone`'s colour.
pub fn dot_el(tone: Tone) -> El {
    threers::ui::view::El::div("width: 8px; height: 8px; border-radius: 4px; flex-shrink: 0")
        .fixed_color("background", &css_rgba(tone.color()))
}

/// `value` between − and + (named Decrease and
/// Increase), a side with no action greyed out.
pub fn stepper_el(value: &str, down: Option<Action>, up: Option<Action>) -> El {
    let side = |a: Option<Action>| a.map(|a| Box::new(act(a)) as Box<dyn Fn(&mut crate::shell::Shell)>);
    threers::ui::view::stepper(
        value,
        (t("app.step.decrease"), t("app.step.increase")),
        side(down),
        side(up),
    )
}

/// `value` stepped by `step` within `min`–`max`,
/// shown as `shown`.
pub fn number_el(value: i64, shown: &str, (step_by, min, max): (i64, i64, i64), make: impl Fn(i64) -> Action) -> El {
    let (down, up) = step(value, step_by, min, max);
    stepper_el(shown, down.map(&make), up.map(&make))
}

/// `c` as CSS, for a kit view's colour that is no theme token (a swatch, a
/// state's tone).
pub fn css_rgba([r, g, b, a]: Rgba) -> String {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgba({}, {}, {}, {a})", c(r), c(g), c(b))
}

/// The name over its description beside a
/// switch, the whole row one control doing `action`.
pub fn toggle_el(name: &str, description: &str, on: bool, action: Action) -> El {
    let act = act(action);
    threers::ui::view::toggle_with(name, described(name, description), on, move |s, _| act(s))
        .padding_edges(threers::ui::view::Edge::Vertical, Space::XXS)
}

/// A setting: the name (with its `value` now at the end of
/// the line) over its description, its `control` under them.
pub fn setting_el(name: &str, value: Option<&str>, description: &str, control: El) -> El {
    use threers::ui::environment::Token;
    use threers::ui::view::{hstack, setting_row, text};
    let control = match value {
        Some(v) => hstack(
            Space::M,
            [
                text(v)
                    .css("white-space: normal; min-width: 0")
                    .foreground(Token::SecondaryText),
                control,
            ],
        )
        .css("flex-wrap: wrap; row-gap: 6px; min-width: 0"),
        None => control,
    };
    setting_row(name, description, control)
}

/// What to do from an empty screen: a button to each of `routes`, the
/// first the likeliest (the accent).
pub fn next_steps(routes: &[crate::pages::Route]) -> El {
    flow_el(routes.iter().enumerate().map(|(i, &r)| {
        let go = crate::pages::Action::Navigate(r);
        threers::ui::view::button(r.title(), move |s: &mut crate::shell::Shell| s.perform(go.clone())).button_style(
            if i == 0 {
                threers::ui::components::ButtonKind::Primary
            } else {
                threers::ui::components::ButtonKind::Secondary
            },
        )
    }))
}

/// A picker of `(label, action)`s, the `selected` one lit: a segmented
/// control for a few short ones, else buttons that wrap.
pub fn choices_el(options: Vec<(String, Action)>, selected: Option<usize>) -> El {
    let (labels, acts): (Vec<String>, Vec<Action>) = options.into_iter().unzip();
    let choose = move |s: &mut crate::shell::Shell, i: usize| s.perform(acts[i].clone());
    let letters: usize = labels.iter().map(|l| l.chars().count()).sum();
    if (2..=4).contains(&labels.len()) && letters <= 22 {
        return threers::ui::view::segmented(labels, selected, choose).css("flex-shrink: 0; align-self: flex-start");
    }
    threers::ui::view::picker(labels, selected, choose)
}

/// A [`setting_el`] control that wants room (a field to type in): most of
/// the line, or all of the one under.
pub fn roomy(control: El) -> El {
    control.fill_width().css("flex-basis: 360px")
}

/// The steps of a range: `value` moved by `step` within `min..=max`, or
/// `None` at an end.
pub fn step(value: i64, step: i64, min: i64, max: i64) -> (Option<i64>, Option<i64>) {
    let down = (value - step).max(min);
    let up = (value + step).min(max);
    ((down < value).then_some(down), (up > value).then_some(up))
}

#[cfg(test)]
mod tests {
    use super::color;

    /// High contrast makes borders and muted text stronger, and only them.
    /// Every accent, in both themes: white reads on its fill, and the ramp
    /// is in order and seen on the card it tints. Each metric is seen, too.
    #[test]
    fn the_colours_hold_in_every_theme() {
        use color::*;
        for (id, accent, _) in ACCENTS {
            let fill = fill_of(accent);
            let lit = [0, 1, 2, 3].map(|i| fill[i] * 0.91 + 0.09);
            assert!(ratio(lit, [1.0; 4]) >= 4.5, "{id}");
            for light in [false, true] {
                let (surfaces, texts) = text_on(accent, light);
                for (i, s) in surfaces.into_iter().enumerate() {
                    for c in texts {
                        assert!(ratio(c, s) >= 4.5, "{id} light {light} surface {i}: {}", ratio(c, s));
                    }
                }
                let card = on_card(accent, light, 0).0;
                let ramp: Vec<f32> = (0..5).map(|i| ratio(on_card(accent, light, i).1, card)).collect();
                assert!(
                    ramp[0] >= 2.0 && ramp.windows(2).all(|w| w[1] > w[0] * 1.15),
                    "{id} {light} {ramp:?}"
                );
            }
            let card = on_card(accent, false, 0).0;
            for (k, c) in dark_metrics() {
                assert!(ratio(c, card) >= 3.0, "{k} with {id}");
            }
        }
    }

    #[test]
    fn high_contrast_strengthens_borders_and_muted_text() {
        let normal = (color::BORDER(), color::MUTED(), color::FOREGROUND());
        color::set_high_contrast(true);
        let strong = (color::BORDER(), color::MUTED(), color::FOREGROUND());
        color::set_high_contrast(false);
        assert!(strong.0[3] > normal.0[3], "a more opaque border");
        assert_ne!(strong.1, normal.1);
        assert_eq!(strong.2, normal.2, "the text itself is as it was");
    }

    /// An accent is taken by its id (an unknown one changes nothing), and it
    /// is what the primary colour is.
    #[test]
    fn the_accent_is_chosen_by_id() {
        assert!(color::set_accent("teal"));
        assert_eq!(color::accent(), "teal");
        assert_eq!(color::ACCENT(), color::fill_of(color::ACCENTS[4].1));
        assert!(!color::set_accent("plaid"));
        assert_eq!(color::accent(), "teal");
        assert!(color::set_accent("violet"));
        assert_eq!(
            color::ACCENT(),
            color::fill_of(color::ACCENTS[0].1),
            "violet, the default"
        );
    }
}
