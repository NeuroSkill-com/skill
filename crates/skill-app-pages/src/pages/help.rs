// SPDX-License-Identifier: GPL-3.0-only
//! Help: the help pages (help/content/<lang>/<tab>.md, in
//! the current language, else English), a tab each, searchable across all
//! of them. A port of src/routes/help; the Electrodes tab (a live chart),
//! the References tab and the voice test widget are still the Tauri app's.

use crate::prelude::*;
use threers::ui::input::Input;
use threers::ui::view::search_field;

use crate::i18n;
use crate::widgets::{markdown_el, warn_el};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/help_files.rs"));
}

/// Where the app keeps its data: always `~/.skill` (see `get_data_dir`).
const DATA_DIR: &str = "~/.skill";
pub const APP_NAME: &str = "NeuroSkill™";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Dashboard,
    Electrodes,
    Settings,
    Windows,
    Api,
    Tts,
    Llm,
    Hooks,
    Privacy,
    References,
    Faq,
}

impl Tab {
    pub const ALL: [Tab; 11] = [
        Tab::Dashboard,
        Tab::Electrodes,
        Tab::Settings,
        Tab::Windows,
        Tab::Api,
        Tab::Tts,
        Tab::Llm,
        Tab::Hooks,
        Tab::Privacy,
        Tab::References,
        Tab::Faq,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Tab::Dashboard => "dashboard",
            Tab::Electrodes => "electrodes",
            Tab::Settings => "settings",
            Tab::Windows => "windows",
            Tab::Api => "api",
            Tab::Tts => "tts",
            Tab::Llm => "llm",
            Tab::Hooks => "hooks",
            Tab::Privacy => "privacy",
            Tab::References => "references",
            Tab::Faq => "faq",
        }
    }

    fn label(self) -> String {
        t(&format!("helpTabs.{}", self.id()))
    }

    /// The tabs search looks through, as the web page's `SEARCH_TABS` (and the FAQ).
    const SEARCHED: [Tab; 9] = [
        Tab::Dashboard,
        Tab::Settings,
        Tab::Windows,
        Tab::Api,
        Tab::Privacy,
        Tab::Hooks,
        Tab::Llm,
        Tab::Tts,
        Tab::Faq,
    ];
}

/// A tab's markdown in `lang` (else English), placeholders filled in.
pub fn raw(tab: Tab, lang: &str) -> String {
    let find = |l: &str| {
        embedded::HELP
            .iter()
            .find(|(code, id, _)| *code == l && *id == tab.id())
            .map(|(_, _, md)| *md)
    };
    find(lang)
        .or_else(|| find("en"))
        .unwrap_or("")
        .replace("{app}", APP_NAME)
        .replace("{dataDir}", DATA_DIR)
}

/// `# Section` with a description, then `## Item`s with bodies (parseHelpMd).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub title: String,
    pub description: String,
    pub items: Vec<(String, String)>,
}

pub fn sections(raw: &str) -> Vec<Section> {
    let mut out: Vec<Section> = vec![];
    let mut buf: Vec<&str> = vec![];
    // Whether the text being gathered is an item's body (else the section's description).
    let mut in_item = false;
    let flush = |out: &mut Vec<Section>, buf: &mut Vec<&str>, in_item: bool| {
        let text = buf.join("\n").trim().to_string();
        buf.clear();
        let Some(s) = out.last_mut() else { return };
        if in_item {
            if let Some(item) = s.items.last_mut() {
                item.1 = text;
            }
        } else if s.description.is_empty() {
            s.description = text;
        }
    };
    for line in raw.lines() {
        if let Some(title) = line.strip_prefix("# ") {
            flush(&mut out, &mut buf, in_item);
            out.push(Section {
                title: title.trim().into(),
                ..Section::default()
            });
            in_item = false;
        } else if let Some(title) = line.strip_prefix("## ") {
            flush(&mut out, &mut buf, in_item);
            if let Some(s) = out.last_mut() {
                s.items.push((title.trim().into(), String::new()));
            }
            in_item = true;
        } else {
            buf.push(line);
        }
    }
    flush(&mut out, &mut buf, in_item);
    out
}

/// `## Question` then the answer (parseFaqMd).
pub fn faq(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut buf: Vec<&str> = vec![];
    for line in raw.lines() {
        if let Some(q) = line.strip_prefix("## ") {
            if let Some(last) = out.last_mut() {
                last.1 = buf.join("\n").trim().to_string();
            }
            out.push((q.trim().into(), String::new()));
            buf.clear();
        } else {
            buf.push(line);
        }
    }
    if let Some(last) = out.last_mut() {
        last.1 = buf.join("\n").trim().to_string();
    }
    out
}

/// One search hit: where, the title, and the start of the text.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub tab: Tab,
    pub title: String,
    pub snippet: String,
}

/// Every item whose title or body holds `query` (any case), as the web page finds them.
pub fn search(query: &str, lang: &str) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let mut hits = vec![];
    for tab in Tab::SEARCHED {
        let md = raw(tab, lang);
        let items: Vec<(String, String)> = if tab == Tab::Faq {
            faq(&md)
        } else {
            sections(&md).into_iter().flat_map(|s| s.items).collect()
        };
        for (title, body) in items {
            if title.to_lowercase().contains(&q) || body.to_lowercase().contains(&q) {
                let mut snippet: String = body.chars().take(160).collect();
                if body.chars().count() > 160 {
                    snippet.push('…');
                }
                hits.push(Hit { tab, title, snippet });
            }
        }
    }
    hits
}

#[derive(Debug, Default)]
pub struct State {
    pub tab: Tab,
    pub query: String,
    /// The voice test's line (Help → Voice).
    pub voice: String,
}

/// Lines the calibration speaks, to try the voice with (as the daemon says
/// them: its voice reads English).
pub const VOICE_SAMPLES: [&str; 5] = [
    "Calibration starting. 2 actions, 3 loops.",
    "Eyes Open",
    "Eyes Closed",
    "Break. Next: Eyes Open.",
    "Calibration complete. 3 loops recorded.",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Open a tab (from the tab bar or a search hit); clears the search.
    Go(Tab),
    /// Open a link in the browser (the shell's to do).
    Open(String),
    /// Put a sample line in the voice test.
    Sample(usize),
    /// Speak the voice test's line (the shell sends it to the daemon).
    Speak,
}

impl State {
    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Go(tab) => {
                self.tab = tab;
                self.query.clear();
            }
            Msg::Sample(i) => {
                if let Some(line) = VOICE_SAMPLES.get(i) {
                    self.voice = (*line).to_string();
                }
            }
            Msg::Open(_) | Msg::Speak => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub tab: Tab,
    pub query: String,
    pub lang: String,
    /// Help → Electrodes: the device's electrodes and their contact.
    pub electrodes: Option<crate::pages::help_electrodes::Model>,
}

pub fn model(s: &State, status: Option<&skill_daemon_common::StatusResponse>) -> Model {
    Model {
        tab: s.tab,
        query: s.query.trim().to_string(),
        lang: i18n::language(),
        electrodes: (s.tab == Tab::Electrodes).then(|| crate::pages::help_electrodes::model(status)),
    }
}

/// The title and the search box, kept while the page is open.
pub fn frame(ui: &mut Ui, input: &mut Input<Shell>, shell: &Shell, parent: NodeId) -> NodeId {
    let query = Binding::new(
        |s: &Shell| state(s).query.clone(),
        |s: &mut Shell, q| state_mut(s).query = q,
    );
    // Built once: the box keeps its text and caret as the page redraws.
    widgets::mount(
        ui,
        input,
        shell,
        parent,
        vec![
            title_bar(crate::pages::Route::Help.title(), "", []),
            search_field(t("help.searchPlaceholder"), query),
        ],
    );
    widgets::vstack(ui, parent, widgets::Space::L)
}

pub fn view(m: &Model) -> Vec<El> {
    let searching = !m.query.is_empty();
    let tabs = flow_el(Tab::ALL.map(|tab| {
        let on = tab == m.tab && !searching;
        button(tab.label(), act(Action::page(Msg::Go(tab))))
            .button_style(if on { ButtonKind::Primary } else { ButtonKind::Secondary })
            .semantics(Semantics::new(Role::Tab).label(tab.label()).selected(on))
    }))
    .semantics(Semantics::new(Role::TabList).label(crate::pages::Route::Help.title()));
    let mut els = vec![tabs];
    if searching {
        let hits = search(&m.query, &m.lang);
        if hits.is_empty() {
            els.push(muted_el(tf("help.searchNoResults", &[("query", &m.query)])));
        }
        els.extend(hits.into_iter().map(|hit| {
            let go = Action::page(Msg::Go(hit.tab));
            inset_group(
                "",
                [
                    text(hit.tab.label())
                        .css("font-size: 11px")
                        .bold()
                        .foreground(Token::SecondaryText),
                    text(hit.title.clone()).bold().wraps(),
                    muted_el(hit.snippet),
                ],
            )
            .css("cursor: pointer")
            .hover("background: var(--hover)")
            .semantics(Semantics::new(Role::Link).label(hit.title))
            .on_click(move |s: &mut Shell, _| s.perform(go.clone()))
        }));
        return els;
    }
    match m.tab {
        Tab::References => els.extend(references()),
        Tab::Electrodes => {
            if let Some(e) = &m.electrodes {
                els.extend(crate::pages::help_electrodes::view(e));
            }
        }
        Tab::Faq => {
            els.extend(
                faq(&raw(Tab::Faq, &m.lang))
                    .into_iter()
                    .map(|(q, a)| inset_group("", [text(q).css("font-size: 15px").bold().wraps(), markdown_el(&a)])),
            );
        }
        tab => {
            for s in sections(&raw(tab, &m.lang)) {
                let mut c = vec![
                    text(s.title.clone())
                        .css("font-size: 18px")
                        .bold()
                        .wraps()
                        .semantics(Semantics::new(Role::Heading(2)).label(s.title.as_str())),
                ];
                if !s.description.is_empty() {
                    c.push(markdown_el(&s.description));
                }
                for (title, body) in &s.items {
                    c.push(
                        vstack(
                            widgets::Space::XS,
                            [
                                text(title.as_str())
                                    .bold()
                                    .wraps()
                                    .semantics(Semantics::new(Role::Heading(3)).label(title.as_str())),
                                markdown_el(body),
                            ],
                        )
                        .alignment(HorizontalAlignment::Leading)
                        .fill_width()
                        .padding_edges(Edge::Top, widgets::Space::S),
                    );
                }
                els.push(inset_group("", c));
            }
            if tab == Tab::Tts {
                els.push(voice_test());
            }
        }
    }
    els
}

/// Help → Voice: a line to hear in the voice in use, typed or picked from
/// what the calibration says.
fn voice_test() -> El {
    let line = Binding::new(
        |s: &Shell| state(s).voice.clone(),
        |s: &mut Shell, v| state_mut(s).voice = v,
    );
    inset_group(
        t("app.help.voiceTest"),
        [
            muted_el(t("app.help.voiceTestHint")),
            text_field(t("app.help.voiceTest"), line).on_submit(|s: &mut Shell| speak(s)),
            choices_el(
                VOICE_SAMPLES
                    .iter()
                    .enumerate()
                    .map(|(i, l)| ((*l).to_string(), Action::page(Msg::Sample(i))))
                    .collect(),
                None,
            ),
            button(t("app.tts.speak"), act(Action::page(Msg::Speak))).button_style(ButtonKind::Primary),
        ],
    )
}

/// Help → References: the research disclaimer, the numbered references
/// (title, authors, where and when, what each backs, its DOI or arXiv link),
/// and the open-source projects the app is built on.
fn references() -> Vec<El> {
    use crate::pages::help_refs::{PROJECTS, REFERENCES};
    let open = |url: String| act(Action::page(Msg::Open(url)));
    let backs = |s: String| note_el(format!("↳ {s}"), Token::Text).modify(widgets::accent_text);
    let disclaimer = inset_group(
        "",
        [
            text(format!("⚠ {}", t("disclaimer.title")))
                .bold()
                .modify(widgets::warn_tone),
            note_el(tf("disclaimer.body", &[("app", APP_NAME)]), Token::Text),
            warn_el(t("disclaimer.nonCommercial")),
        ],
    );
    let mut refs = vec![muted_el(tf("helpRef.sectionDesc", &[("app", APP_NAME)]))];
    for (i, r) in REFERENCES.iter().enumerate() {
        let n = r.n;
        let mut info = vec![
            text(t(&format!("helpRef.title{n}"))).bold().wraps(),
            small_el(t(&format!("helpRef.authors{n}"))),
            small_el(format!("{}, {}", t(&format!("helpRef.journal{n}")), r.year)),
            backs(t(&format!("helpRef.metrics{n}"))),
        ];
        if let Some((label, url)) = r.link() {
            info.push(button(label, open(url)).button_style(ButtonKind::Plain));
        }
        refs.push(
            hstack(
                widgets::Space::M,
                [
                    text(format!("[{}]", i + 1))
                        .bold()
                        .foreground(Token::SecondaryText)
                        .css("width: 34px; flex-shrink: 0"),
                    vstack(widgets::Space::XXS, info)
                        .alignment(HorizontalAlignment::Leading)
                        .fill_width(),
                ],
            )
            .vertical_alignment(VerticalAlignment::Top)
            .fill_width()
            .padding_edges(Edge::Vertical, widgets::Space::S),
        );
    }
    let mut projects = vec![muted_el(tf("helpRef.ossDesc", &[("app", APP_NAME)]))];
    projects.extend(PROJECTS.iter().map(|p| {
        vstack(
            widgets::Space::XXS,
            [
                hstack(
                    widgets::Space::S,
                    [
                        button(p.name, open(p.url.to_string())).button_style(ButtonKind::Plain),
                        small_el(p.lang),
                    ],
                ),
                note_el(p.desc, Token::Text),
                backs(p.role.to_string()),
            ],
        )
        .alignment(HorizontalAlignment::Leading)
        .fill_width()
        .padding_edges(Edge::Vertical, widgets::Space::S)
    }));
    vec![
        disclaimer,
        inset_group(t("helpRef.sectionTitle"), refs),
        inset_group(t("helpRef.ossTitle"), projects),
    ]
}

impl PageMsg for Msg {
    fn apply(self, s: &mut Shell) {
        match self {
            // A link from Help (a reference, a project): the browser's.
            Msg::Open(url) => s.ask_app(crate::shell::AppRequest::Open(url)),
            Msg::Speak => speak(s),
            m => state_mut(s).update(m),
        }
    }
}

/// Help → Voice: the test line, spoken by the daemon's voice.
pub fn speak(s: &mut Shell) {
    let text = state(s).voice.trim().to_string();
    if !text.is_empty() {
        s.send(Request::post("/v1/tts/speak", json!({ "text": text })));
    }
}

page_state!();

#[cfg(test)]
mod tests {
    use super::*;

    /// Every reference has its words in English (the other languages fall
    /// back to them) and a link, numbered as the web app numbered them.
    #[test]
    fn every_reference_has_its_words_and_a_link() {
        use crate::pages::help_refs::{PROJECTS, REFERENCES};
        let en = skill_i18n::table("en").unwrap();
        for r in &REFERENCES {
            for part in ["title", "authors", "journal", "metrics"] {
                assert!(
                    en.contains_key(&format!("helpRef.{part}{}", r.n)),
                    "helpRef.{part}{}",
                    r.n
                );
            }
            let (label, url) = r.link().expect("a link");
            assert!(url.starts_with("https://") && !label.is_empty(), "{}", r.n);
        }
        assert_eq!(REFERENCES.len(), 61);
        assert!(PROJECTS.iter().all(|p| p.url.starts_with("https://")));
        assert!(
            !PROJECTS.iter().any(|p| ["Tauri", "Svelte"].contains(&p.name)),
            "not used any more"
        );
    }

    /// Each language has its own copy of every English help page, so none
    /// falls back to English unnoticed.
    #[test]
    fn every_language_has_every_page() {
        let pages = |lang: &str| -> Vec<&str> {
            let mut p: Vec<&str> = embedded::HELP
                .iter()
                .filter(|(l, ..)| *l == lang)
                .map(|(_, id, _)| *id)
                .collect();
            p.sort_unstable();
            p
        };
        let english = pages("en");
        assert!(!english.is_empty());
        for lang in crate::i18n::languages() {
            assert_eq!(pages(&lang), english, "{lang}");
        }
    }

    #[test]
    fn parses_sections_and_items_as_the_web_does() {
        let md = "# Main\nIntro *text*.\n\n## First\nBody one.\n\n## Second\nBody two.\n# Other\n## Only\nx";
        let s = sections(md);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].description, "Intro *text*.");
        assert_eq!(
            s[0].items,
            [
                ("First".into(), "Body one.".into()),
                ("Second".into(), "Body two.".into())
            ]
        );
        assert_eq!(s[1].items, [("Only".into(), "x".into())]);
    }

    #[test]
    fn every_language_has_every_tab_or_falls_back() {
        for tab in Tab::SEARCHED {
            for lang in ["en", "de", "ja", "zh", "xx"] {
                assert!(!raw(tab, lang).is_empty(), "{tab:?} {lang}");
            }
        }
    }

    #[test]
    fn placeholders_are_filled() {
        let md = raw(Tab::Faq, "en");
        assert!(!md.contains("{dataDir}") && !md.contains("{app}"));
        assert!(md.contains("~/.skill/"));
    }

    #[test]
    fn search_finds_titles_and_bodies_across_tabs() {
        let hits = search("BIDS", "en");
        assert!(hits.iter().any(|h| h.tab == Tab::Faq), "{hits:?}");
        assert!(search("", "en").is_empty());
        assert!(search("zzzz-no-such-thing", "en").is_empty());
    }
}
