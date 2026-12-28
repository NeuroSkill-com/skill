// SPDX-License-Identifier: GPL-3.0-only
//! Settings: the web app's tabs in its groups (Advanced behind a toggle).
//! Each tab reads its config as the daemon's JSON, edits the fields it has controls for, and
//! sends the whole of it back, so fields this build does not know survive.
use crate::prelude::*;

pub mod activity;
pub mod appearance;
pub mod calibration;
pub mod clients;
pub mod devices;
pub mod embeddings;
pub mod exg;
pub mod extensions;
pub mod general;
pub mod goals;
pub mod hooks;
pub mod icons;
pub mod llm;
pub mod lsl;
pub mod permissions;
pub mod pvt;
pub mod screenshots;
pub mod shortcuts;
pub mod signal;
pub mod sleep;
pub mod terminal;
pub mod tokens;
pub mod tools;
pub mod tts;
pub mod umap;
pub mod updates;
pub mod validation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Devices,
    Exg,
    Calibration,
    Sleep,
    Embeddings,
    Llm,
    Tts,
    Activity,
    Screenshots,
    Permissions,
    Extensions,
    Goals,
    Tools,
    Appearance,
    Shortcuts,
    Updates,
    Tokens,
    Settings,
    Lsl,
    Umap,
    Hooks,
    Terminal,
    Clients,
    Validation,
    /// The EEG as it arrives (Advanced).
    Signal,
}

/// Every tab, in the sidebar's order.
pub fn all_tabs() -> impl Iterator<Item = Tab> {
    GROUPS.iter().flat_map(|(_, tabs, _)| tabs.iter().copied())
}

impl Tab {
    pub fn id(self) -> &'static str {
        match self {
            Tab::Devices => "devices",
            Tab::Exg => "exg",
            Tab::Calibration => "calibration",
            Tab::Sleep => "sleep",
            Tab::Embeddings => "embeddings",
            Tab::Llm => "llm",
            Tab::Tts => "tts",
            Tab::Activity => "activity",
            Tab::Screenshots => "screenshots",
            Tab::Permissions => "permissions",
            Tab::Extensions => "extensions",
            Tab::Goals => "goals",
            Tab::Tools => "tools",
            Tab::Appearance => "appearance",
            Tab::Shortcuts => "shortcuts",
            Tab::Updates => "updates",
            Tab::Tokens => "tokens",
            Tab::Settings => "settings",
            Tab::Lsl => "lsl",
            Tab::Umap => "umap",
            Tab::Hooks => "hooks",
            Tab::Terminal => "terminal",
            Tab::Clients => "clients",
            Tab::Validation => "validation",
            Tab::Signal => "signal",
        }
    }

    pub fn label(self) -> String {
        t(&format!("settingsTabs.{}", self.id()))
    }

    pub fn parse(id: &str) -> Option<Tab> {
        all_tabs().find(|t| t.id() == id)
    }

    /// What the tab reads when it opens.
    fn on_enter(self) -> Vec<Request> {
        match self {
            Tab::Sleep => vec![Request::get(sleep::PATH, sleep::TAG)],
            Tab::Umap => umap::on_enter(),
            Tab::Tokens => tokens::on_enter(),
            Tab::Terminal => terminal::on_enter(),
            Tab::Screenshots => screenshots::on_enter(),
            Tab::Goals => goals::on_enter(),
            Tab::Exg => exg::on_enter(),
            Tab::Llm => llm::on_enter(),
            Tab::Tts => tts::on_enter(),
            Tab::Embeddings => embeddings::on_enter(),
            Tab::Calibration => calibration::on_enter(),
            Tab::Tools => tools::on_enter(),
            Tab::Permissions => permissions::on_enter(),
            Tab::Devices => devices::on_enter(),
            Tab::Shortcuts => shortcuts::on_enter(),
            Tab::Settings => general::on_enter(),
            Tab::Extensions => extensions::on_enter(),
            Tab::Validation => validation::on_enter(),
            Tab::Clients => clients::on_enter(),
            Tab::Hooks => hooks::on_enter(),
            Tab::Lsl => lsl::on_enter(),
            Tab::Activity => activity::on_enter(),
            _ => vec![],
        }
    }
}

/// The page's two columns, as tall as the window gives them, each
/// scrolling on its own and kept as what is in it is redrawn (a poll's
/// news does not scroll it back). Returns the tab's; the sidebar's is
/// before it.
pub fn frame(ui: &mut Ui, shell: &crate::shell::Shell, parent: NodeId) -> NodeId {
    state(shell).shown.set(None);
    let page = ui.add_box(
        parent,
        threers::style! { display: flex; flex-direction: row; gap: 16px; flex: 1; min-height: 0; },
    );
    // In a narrow window the icons alone, named under the pointer.
    let side = ui.add_box(
        page,
        threers::style! { display: flex; flex-direction: column; overflow: auto; width: 44px; flex-shrink: 0; padding: 0 4px 0 0; box-sizing: border-box; },
    );
    ui.when_style(
        side,
        threers::ui::states::When::default().min_width(ROOMY),
        "width: 220px; padding-right: 16px",
    );
    ui.add_box(
        page,
        threers::style! { display: flex; flex-direction: column; overflow: auto; flex: 1; min-width: 0; },
    )
}

/// The web page's TAB_GROUPS: (label key, tabs, advanced).
pub const GROUPS: [(&str, &[Tab], bool); 6] = [
    (
        "settings.group.signal",
        &[Tab::Devices, Tab::Exg, Tab::Calibration, Tab::Sleep],
        false,
    ),
    (
        "settings.group.intelligence",
        &[Tab::Embeddings, Tab::Llm, Tab::Tts],
        false,
    ),
    (
        "settings.group.capture",
        &[Tab::Activity, Tab::Screenshots, Tab::Permissions, Tab::Extensions],
        false,
    ),
    ("settings.group.automation", &[Tab::Goals, Tab::Tools], false),
    (
        "settings.group.app",
        &[
            Tab::Appearance,
            Tab::Shortcuts,
            Tab::Updates,
            Tab::Tokens,
            Tab::Settings,
        ],
        false,
    ),
    (
        "settings.group.advanced",
        &[
            Tab::Signal,
            Tab::Lsl,
            Tab::Umap,
            Tab::Hooks,
            Tab::Terminal,
            Tab::Clients,
            Tab::Validation,
        ],
        true,
    ),
];

/// What a tab is for, for its head.
fn description(tab: Tab) -> String {
    let key = match tab {
        Tab::Devices => "devices.subtitle",
        Tab::Exg => "exg.subtitle",
        Tab::Goals => "goals.subtitle",
        Tab::Hooks => "hooks.subtitle",
        Tab::Sleep => "sleepSettings.subtitle",
        Tab::Tokens => "tokens.desc",
        Tab::Validation => "validation.intro",
        Tab::Permissions => return tf("perm.intro", &[("app", "NeuroSkill")]),
        _ => return t(&format!("app.tab.{}", tab.id())),
    };
    t(key)
}

/// The tabs in the sidebar's order: Advanced's only while it is open.
pub fn visible_tabs(advanced: bool) -> Vec<Tab> {
    GROUPS
        .iter()
        .filter(|(_, _, adv)| advanced || !adv)
        .flat_map(|(_, tabs, _)| tabs.iter().copied())
        .collect()
}

/// The tab a digit chooses, as the web page had it: ⌘1–⌘9 the first nine,
/// ⌘0 the tenth; with `extended` (⌃⌘, Ctrl+Alt off the Mac) 1–9 the 11th
/// to 19th.
pub fn tab_for_digit(advanced: bool, digit: u32, extended: bool) -> Option<Tab> {
    let i = match (extended, digit) {
        (false, 1..=9) => digit as usize - 1,
        (false, 0) => 9,
        (true, 1..=9) => 9 + digit as usize,
        _ => return None,
    };
    visible_tabs(advanced).get(i).copied()
}

/// The shortcut shown beside the `i`th visible tab (`None` past the 19th).
pub fn shortcut_label(i: usize) -> Option<String> {
    let mac = cfg!(target_os = "macos");
    let digit = match i {
        0..=8 => i + 1,
        9 => 0,
        10..=18 => i - 9,
        _ => return None,
    };
    let modifier = match (i < 10, mac) {
        (true, true) => "⌘",
        (true, false) => "Ctrl+",
        (false, true) => "⌃⌘",
        (false, false) => "Ctrl+Alt+",
    };
    Some(format!("{modifier}{digit}"))
}

fn is_advanced(tab: Tab) -> bool {
    GROUPS.iter().any(|(_, tabs, adv)| *adv && tabs.contains(&tab))
}

/// One tab's config as the daemon gave it, and whether it was edited since.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TabData {
    pub value: Option<Value>,
    pub dirty: bool,
}

#[derive(Debug)]
pub struct State {
    pub tab: Tab,
    pub advanced: bool,
    /// What the sidebar's search has typed: the tabs it names or describes.
    pub query: String,
    pub sleep: TabData,
    pub umap: TabData,
    pub umap_backends: Option<Value>,
    pub tokens: tokens::State,
    pub terminal: terminal::State,
    pub screenshots: screenshots::State,
    pub goals: goals::State,
    pub exg: exg::State,
    pub llm: llm::State,
    pub tts: tts::State,
    pub embeddings: embeddings::State,
    pub calibration: calibration::State,
    pub tools: tools::State,
    pub permissions: permissions::State,
    pub devices: devices::State,
    pub shortcuts: shortcuts::State,
    pub updates: updates::State,
    pub general: general::State,
    pub extensions: extensions::State,
    pub validation: validation::State,
    pub clients: clients::State,
    pub hooks: hooks::State,
    pub lsl: lsl::State,
    pub activity: activity::State,
    /// What a tab asks of the app itself; the shell passes it on.
    pub app: Vec<crate::shell::AppRequest>,
    /// The tab drawn last, to notice another.
    pub shown: std::cell::Cell<Option<Tab>>,
    /// The sidebar's item to scroll to once it is laid out.
    pub reveal: std::cell::Cell<Option<NodeId>>,
}

impl Default for State {
    fn default() -> Self {
        // As the web page: on Devices.
        State {
            query: String::new(),
            tab: Tab::Devices,
            advanced: false,
            sleep: TabData::default(),
            umap: TabData::default(),
            umap_backends: None,
            tokens: tokens::State::default(),
            terminal: terminal::State::default(),
            screenshots: screenshots::State::default(),
            goals: goals::State::default(),
            exg: exg::State::default(),
            llm: llm::State::default(),
            tts: tts::State::default(),
            embeddings: embeddings::State::default(),
            calibration: calibration::State::default(),
            tools: tools::State::default(),
            permissions: permissions::State::default(),
            devices: devices::State::default(),
            shortcuts: shortcuts::State::default(),
            updates: updates::State::default(),
            general: general::State::default(),
            extensions: extensions::State::default(),
            validation: validation::State::default(),
            clients: clients::State::default(),
            hooks: hooks::State::default(),
            lsl: lsl::State::default(),
            activity: activity::State::default(),
            app: vec![],
            shown: Default::default(),
            reveal: Default::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Tab(Tab),
    ToggleAdvanced,
    Sleep(sleep::Msg),
    Umap(umap::Msg),
    Tokens(tokens::Msg),
    Terminal(terminal::Msg),
    Screenshots(screenshots::Msg),
    Goals(goals::Msg),
    Exg(exg::Msg),
    Llm(llm::Msg),
    Tts(tts::Msg),
    Embeddings(embeddings::Msg),
    Calibration(calibration::Msg),
    Tools(tools::Msg),
    Permissions(permissions::Msg),
    Devices(devices::Msg),
    Appearance(appearance::Msg),
    Shortcuts(shortcuts::Msg),
    Updates(updates::Msg),
    General(general::Msg),
    Extensions(extensions::Msg),
    Validation(validation::Msg),
    Clients(clients::Msg),
    Activity(activity::Msg),
    Hooks(hooks::Msg),
    Lsl(lsl::Msg),
}

impl State {
    /// What the page reads when it opens: the open tab's config.
    pub fn on_enter(&mut self) -> Vec<Request> {
        if self.tab == Tab::Updates {
            return updates::on_enter(&mut self.updates);
        }
        self.tab.on_enter()
    }

    /// What the open tab wants polled.
    pub fn needs(&self) -> crate::daemon::Needs {
        use crate::daemon::polled::*;
        let reads: &[&'static str] = match self.tab {
            Tab::Screenshots => &[SCREENSHOT_METRICS],
            Tab::Goals => &[DND_STATUS],
            Tab::Exg => &[EXG_STATUS],
            Tab::Llm => &[LLM_STATUS],
            Tab::Tts => &[TTS_STATUS],
            Tab::Devices => &[DEVICES, DEVICE_LOG],
            Tab::Settings => &[GPU_STATS, ACTIVE_WINDOW, LAST_INPUT],
            Tab::Validation => &[FATIGUE],
            Tab::Clients => &[IROH_INFO, IROH_CLIENTS],
            Tab::Hooks => &[HOOK_STATUSES],
            _ => &[],
        };
        crate::daemon::Needs {
            downloads: self.tab == Tab::Llm,
            reads: reads.to_vec(),
        }
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Tab(tab) => {
                self.tab = tab;
                // An advanced tab opened directly shows its group.
                self.advanced |= is_advanced(tab);
                self.on_enter()
            }
            Msg::ToggleAdvanced => {
                self.advanced = !self.advanced;
                // As the web page: hiding Advanced leaves its tabs.
                if !self.advanced && is_advanced(self.tab) {
                    self.tab = Tab::Devices;
                    return self.tab.on_enter();
                }
                vec![]
            }
            Msg::Sleep(m) => sleep::update(&mut self.sleep, &m),
            Msg::Umap(m) => umap::update(&mut self.umap, &m),
            Msg::Tokens(m) => self.tokens.update(m),
            Msg::Terminal(m) => self.terminal.update(m),
            Msg::Screenshots(m) => self.screenshots.update(m),
            Msg::Goals(m) => self.goals.update(m),
            Msg::Exg(m) => self.exg.update(m),
            Msg::Llm(m) => self.llm.update(m),
            Msg::Tts(m) => self.tts.update(m),
            Msg::Embeddings(m) => self.embeddings.update(m),
            Msg::Calibration(m) => self.calibration.update(m),
            Msg::Tools(m) => self.tools.update(m),
            Msg::Permissions(m) => self.permissions.update(m),
            Msg::Devices(m) => self.devices.update(m),
            Msg::Appearance(m) => appearance::update(m, &mut self.app),
            Msg::Shortcuts(m) => self.shortcuts.update(m, &mut self.app),
            Msg::Updates(m) => self.updates.update(m, &mut self.app),
            Msg::General(m) => self.general.update(m, &mut self.app),
            Msg::Extensions(m) => self.extensions.update(m),
            Msg::Validation(m) => self.validation.update(m),
            Msg::Clients(m) => self.clients.update(m),
            Msg::Activity(m) => self.activity.update(m, &mut self.app),
            Msg::Hooks(m) => self.hooks.update(m),
            Msg::Lsl(m) => self.lsl.update(m),
        }
    }

    /// When the open tab next has something to do: the reaction-time task's
    /// dots and clock, LSL's automatic scans.
    pub fn deadline(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        match self.tab {
            Tab::Validation => self.validation.deadline(now),
            Tab::Lsl => self.lsl.deadline(),
            _ => None,
        }
    }

    pub fn tick(&mut self, now: std::time::Instant) -> Vec<Request> {
        match self.tab {
            Tab::Validation => self.validation.tick(now),
            Tab::Lsl => self.lsl.tick(now),
            _ => vec![],
        }
    }

    /// What to read again when the app comes back to the front: the
    /// permissions, which the user may just have granted in System Settings.
    pub fn on_focus(&self) -> Vec<Request> {
        if self.tab == Tab::Permissions {
            permissions::on_enter()
        } else {
            vec![]
        }
    }

    /// Takes what the daemon sent; returns anything it calls for next.
    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) -> Vec<Request> {
        self.tokens.receive(fetched);
        self.terminal.receive(fetched, error);
        self.screenshots.receive(fetched, error);
        self.goals.receive(fetched);
        self.exg.receive(fetched, error);
        self.llm.receive(fetched);
        self.tts.receive(fetched);
        self.embeddings.receive(fetched, error);
        self.tools.receive(fetched, error);
        self.permissions.receive(fetched);
        self.devices.receive(fetched);
        self.shortcuts.receive(fetched);
        self.updates.receive(fetched);
        self.general.receive(fetched);
        self.extensions.receive(fetched, &mut self.app);
        self.validation.receive(fetched);
        let mut next = self.calibration.receive(fetched);
        next.extend(self.clients.receive(fetched));
        self.hooks.receive(fetched);
        self.lsl.receive(fetched);
        self.activity.receive(fetched);
        for f in fetched {
            if let Fetched::Json { tag, value } = f {
                match *tag {
                    sleep::TAG => {
                        self.sleep = TabData {
                            value: Some(value.clone()),
                            dirty: false,
                        }
                    }
                    // Not over edits waiting for Apply.
                    umap::TAG if !self.umap.dirty => {
                        self.umap = TabData {
                            value: Some(value.clone()),
                            dirty: false,
                        }
                    }
                    umap::BACKENDS_TAG => self.umap_backends = Some(value.clone()),
                    _ => {}
                }
            }
        }
        next
    }
}

/// What the open tab shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Sleep(TabData),
    Umap(TabData, Option<Value>),
    Tokens(tokens::Model),
    Terminal(terminal::Model),
    Screenshots(screenshots::Model),
    Goals(goals::Model),
    Exg(exg::Model),
    Llm(llm::Model),
    Tts(tts::Model),
    Embeddings(embeddings::Model),
    Calibration(calibration::Model),
    Tools(tools::Model),
    Permissions(permissions::Model),
    Devices(devices::Model),
    Appearance(appearance::Model),
    Shortcuts(shortcuts::Model),
    Updates(updates::Model),
    General(general::Model),
    Extensions(extensions::Model),
    Clients(clients::Model),
    Hooks(hooks::Model),
    Lsl(lsl::Model),
    Activity(activity::Model),
    Validation(validation::Model),
    Signal(signal::Model),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub tab: Tab,
    pub advanced: bool,
    pub query: String,
    pub body: Body,
    pub error: Option<String>,
    pub lang: String,
}

/// The open tab's model.
fn body(s: &State, snap: &crate::daemon::Snapshot, info: &crate::shell::AppInfo) -> Body {
    match s.tab {
        Tab::Sleep => Body::Sleep(s.sleep.clone()),
        Tab::Umap => Body::Umap(s.umap.clone(), s.umap_backends.clone()),
        Tab::Tokens => Body::Tokens(tokens::model(&s.tokens)),
        Tab::Terminal => Body::Terminal(terminal::model(&s.terminal)),
        Tab::Screenshots => Body::Screenshots(screenshots::model(
            &s.screenshots,
            snap.read(crate::daemon::polled::SCREENSHOT_METRICS),
        )),
        Tab::Goals => Body::Goals(goals::model(&s.goals, snap.read(crate::daemon::polled::DND_STATUS))),
        Tab::Exg => Body::Exg(exg::model(&s.exg, snap.read(crate::daemon::polled::EXG_STATUS))),
        Tab::Llm => Body::Llm(llm::model(
            &s.llm,
            snap.read(crate::daemon::polled::LLM_STATUS),
            snap.downloads.as_ref(),
        )),
        Tab::Tts => Body::Tts(tts::model(&s.tts, snap.read(crate::daemon::polled::TTS_STATUS))),
        Tab::Embeddings => Body::Embeddings(embeddings::model(&s.embeddings)),
        Tab::Calibration => Body::Calibration(calibration::model(&s.calibration)),
        Tab::Tools => Body::Tools(tools::model(&s.tools)),
        Tab::Permissions => Body::Permissions(permissions::model(&s.permissions)),
        Tab::Devices => Body::Devices(devices::model(&s.devices, snap)),
        Tab::Appearance => Body::Appearance(appearance::Model {
            language: crate::i18n::language(),
            scale: info.scale,
            theme: info.theme.clone(),
            accent: info.accent.clone(),
            high_contrast: info.high_contrast,
            glass: (info.glass, crate::widgets::color::glass_able()),
        }),
        Tab::Shortcuts => Body::Shortcuts(shortcuts::model(&s.shortcuts)),
        Tab::Updates => Body::Updates(updates::model(&s.updates, info)),
        Tab::Settings => Body::General(general::model(&s.general, snap)),
        Tab::Extensions => Body::Extensions(extensions::model(&s.extensions)),
        Tab::Clients => Body::Clients(clients::model(&s.clients, snap)),
        Tab::Hooks => Body::Hooks(hooks::model(&s.hooks, snap.read(crate::daemon::polled::HOOK_STATUSES))),
        Tab::Lsl => Body::Lsl(lsl::model(&s.lsl, snap.status.as_ref())),
        Tab::Activity => Body::Activity(activity::model(&s.activity)),
        Tab::Signal => Body::Signal(signal::model(snap.status.as_ref())),
        Tab::Validation => Body::Validation(validation::model(
            &s.validation,
            snap.read(crate::daemon::polled::FATIGUE),
        )),
    }
}

pub fn model(s: &State, snap: &crate::daemon::Snapshot, info: &crate::shell::AppInfo) -> Model {
    Model {
        tab: s.tab,
        advanced: s.advanced,
        query: s.query.clone(),
        body: body(s, snap, info),
        error: snap.action_error.as_deref().map(crate::daemon::said),
        lang: crate::i18n::language(),
    }
}

/// The tabs `query` names or describes, in the sidebar's order; `None` for no query.
fn found(query: &str) -> Option<Vec<Tab>> {
    (!query.trim().is_empty()).then(|| found_tabs(query))
}

fn found_tabs(query: &str) -> Vec<Tab> {
    let q = query.trim().to_lowercase();
    all_tabs()
        .filter(|&tab| {
            let words = format!("{} {}", tab.label(), description(tab)).to_lowercase();
            q.split_whitespace().all(|w| words.contains(w))
        })
        .collect()
}

fn msg(m: Msg) -> Action {
    Action::page(m)
}

/// In a window from this wide, the sidebar has its words beside its icons …
const ROOMY: f32 = 744.0;
/// … which is, in its own column, from this wide.
const WORDS: f32 = 120.0;

pub fn render(
    ui: &mut Ui,
    input: &mut threers::ui::input::Input<crate::shell::Shell>,
    shell: &crate::shell::Shell,
    parent: NodeId,
    m: &Model,
) {
    use threers::ui::environment::Token;
    use threers::ui::view::{hstack, text, vstack};

    // The sidebar, as the web app's: each tab with its icon and shortcut,
    // under its group's name; Advanced's behind its disclosure.
    let visible = visible_tabs(m.advanced);
    let item = |tab: Tab| {
        let on = tab == m.tab;
        let keys = visible.iter().position(|&t| t == tab).and_then(shortcut_label);
        hstack(
            widgets::Space::S,
            [
                // As the Mac's: white on a tile of its own colour.
                threers::ui::view::icon(icons::of(tab), 14.0, 2.0)
                    .css("padding: 4px; border-radius: 6px; flex-shrink: 0; color: #ffffff")
                    .css(&format!("background: {}", icons::colour(tab))),
                text(tab.label())
                    .css("font-size: 14px")
                    .foreground(if on { Token::OnAccent } else { Token::Text })
                    .fill_width()
                    .css("display: none")
                    .at_width(WORDS, "display: block"),
                text(keys.unwrap_or_default())
                    .css("font-size: 11px")
                    .foreground(if on { Token::OnAccent } else { Token::SecondaryText })
                    .css("display: none")
                    .at_width(WORDS, "display: block"),
            ],
        )
        .padding_edges(threers::ui::view::Edge::Vertical, 5.0)
        .padding_edges(threers::ui::view::Edge::Horizontal, 8.0)
        .corner_radius(8.0)
        .css("cursor: pointer; align-self: stretch")
        .when(on, |e| e.background(Token::Accent))
        .when(!on, |e| e.hover("background: var(--hover)"))
        .help(tab.label())
        // (one stop for Tab, the chosen one: the arrows move between them)
        .semantics(
            Semantics::new(Role::Tab)
                .label(tab.label())
                .selected(on)
                .tab_index(if on { 0 } else { -1 }),
        )
        .on_click(move |s: &mut crate::shell::Shell, _| s.perform(msg(Msg::Tab(tab))))
    };
    let heading = |key: &str| {
        text(t(key))
            .css("font-size: 11px; font-weight: 600; padding: 12px 10px 4px")
            .foreground(Token::SecondaryText)
            .semantics(Semantics::new(Role::Heading(2)).label(t(key)))
            .css("display: none")
            .at_width(WORDS, "display: block")
    };
    // A search over the tabs, Advanced's too: what they are called and for.
    let query = threers::ui::binding::Binding::new(
        |s: &crate::shell::Shell| state(s).query.clone(),
        |s: &mut crate::shell::Shell, v| state_mut(s).query = v,
    );
    let found = found(&m.query);
    // The tabs in the order shown (for the arrow keys).
    let mut shown: Vec<Tab> = vec![];
    let mut side: Vec<widgets::El> = vec![
        threers::ui::view::text_field(t("app.settings.search"), query)
            .on_submit(|s: &mut crate::shell::Shell| {
                if let Some(&tab) = found_tabs(&state_mut(s).query).first() {
                    s.msg(Msg::Tab(tab));
                }
            })
            .css("margin: 0 4px 6px; display: none")
            .at_width(WORDS, "display: flex"),
    ];
    if let Some(found) = found {
        if found.is_empty() {
            side.push(
                text(t("app.settings.noneFound"))
                    .css("font-size: 12px; padding: 8px 10px")
                    .foreground(Token::SecondaryText),
            );
        }
        shown.extend(found.iter().copied());
        side.extend(found.into_iter().map(item));
    }
    for (key, tabs, advanced) in GROUPS.iter().filter(|_| m.query.trim().is_empty()) {
        if *advanced {
            let way = if m.advanced {
                threers::ui::view::Chevron::Down
            } else {
                threers::ui::view::Chevron::Forward
            };
            side.push(
                hstack(
                    widgets::Space::S,
                    [
                        threers::ui::view::chevron(way, 16.0).foreground(Token::SecondaryText),
                        text(t(key))
                            .css("font-size: 14px; font-weight: 600; display: none")
                            .at_width(WORDS, "display: block"),
                    ],
                )
                .css("padding: 12px 10px 7px; cursor: pointer; align-self: stretch")
                .help(t(key))
                .semantics(Semantics::new(Role::Button).label(t(key)).expanded(m.advanced))
                .on_click(|s: &mut crate::shell::Shell, _| s.perform(msg(Msg::ToggleAdvanced))),
            );
            if m.advanced {
                shown.extend(tabs.iter().copied());
                side.extend(tabs.iter().map(|&t| item(t)));
            }
        } else {
            side.push(heading(key));
            shown.extend(tabs.iter().copied());
            side.extend(tabs.iter().map(|&t| item(t)));
        }
    }
    let at = m.tab;
    let sidebar = vstack(2.0, side)
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .css("flex-shrink: 0")
        .semantics(Semantics::new(Role::TabList).label(crate::pages::Route::Settings.title()))
        // Up and Down open the tab above or below, and take the focus there.
        .on_key(move |s: &mut crate::shell::Shell, ui, key, list, cx| {
            let n = shown.len();
            let Some(i) = shown.iter().position(|&t| t == at) else {
                return false;
            };
            let to = match key {
                "ArrowDown" if n > 0 => shown[(i + 1) % n],
                "ArrowUp" if n > 0 => shown[(i + n - 1) % n],
                _ => return false,
            };
            s.perform(msg(Msg::Tab(to)));
            let label = to.label();
            let row = ui.children(list).iter().copied().find(|&c| {
                ui.semantics(c)
                    .is_some_and(|x| x.role == Role::Tab && x.label.as_deref() == Some(label.as_str()))
            });
            if let Some(row) = row {
                cx.focus(row);
            }
            true
        });
    // As the web app's panes: a head with the tab's icon and what it is for.
    let mut els: Vec<widgets::El> = vec![threers::ui::view::hero(
        icons::of(m.tab),
        m.tab.label(),
        description(m.tab),
        None,
    )];
    if let Some(e) = &m.error {
        els.push(widgets::error_el(e.as_str()));
    }
    els.extend(match &m.body {
        Body::Sleep(d) => sleep::view(d),
        Body::Umap(d, backends) => umap::view(d, backends.as_ref()),
        Body::Tokens(x) => tokens::view(x),
        Body::Terminal(x) => terminal::view(x),
        Body::Screenshots(x) => screenshots::view(x),
        Body::Goals(x) => goals::view(x),
        Body::Exg(x) => exg::view(x),
        Body::Llm(x) => llm::view(x),
        Body::Tts(x) => tts::view(x),
        Body::Embeddings(x) => embeddings::view(x),
        Body::Calibration(x) => calibration::view(x),
        Body::Tools(x) => tools::view(x),
        Body::Permissions(x) => permissions::view(x),
        Body::Devices(x) => devices::view(x),
        Body::Appearance(x) => appearance::view(x),
        Body::Shortcuts(x) => shortcuts::view(x),
        Body::Updates(x) => updates::view(x),
        Body::General(x) => general::view(x),
        Body::Extensions(x) => extensions::view(x),
        Body::Clients(x) => clients::view(x),
        Body::Hooks(x) => hooks::view(shell, x),
        Body::Lsl(x) => lsl::view(x),
        Body::Activity(x) => activity::view(x),
        Body::Validation(x) => validation::view(x),
        Body::Signal(x) => signal::view(x),
    });
    let content = vstack(16.0, els)
        .alignment(threers::ui::view::HorizontalAlignment::Leading)
        .fill_width()
        .css("min-width: 0");
    if let Some(column) = side_of(ui, parent) {
        widgets::mount(ui, input, shell, column, vec![sidebar]);
        if state(shell).shown.replace(Some(m.tab)) != Some(m.tab) {
            // Another tab is another page.
            ui.clear_children(parent);
            ui.scroll_to(parent, 0.0);
            state(shell).reveal.set(selected_tab(ui, column));
        }
    }
    widgets::mount(ui, input, shell, parent, vec![content]);
}

/// The sidebar's column, before the tab's (see [`frame`]).
fn side_of(ui: &Ui, tab: NodeId) -> Option<NodeId> {
    ui.children(ui.parent(tab)?).first().copied().filter(|&n| n != tab)
}

fn selected_tab(ui: &Ui, at: NodeId) -> Option<NodeId> {
    if ui
        .semantics(at)
        .is_some_and(|s| s.role == Role::Tab && s.selected == Some(true))
    {
        return Some(at);
    }
    ui.children(at).iter().find_map(|&c| selected_tab(ui, c))
}

impl PageMsg for Msg {
    fn apply(self, s: &mut Shell) {
        let tab = state(s).tab;
        for r in state_mut(s).update(self) {
            s.send(r);
        }
        // Another tab may want something else polled.
        if state(s).tab != tab && s.route == Route::Settings {
            s.send(Request::Need(needs(s)));
        }
        for r in std::mem::take(&mut state_mut(s).app) {
            s.ask_app(r);
        }
    }
}

/// What Settings polls: the open tab's, and the page's own downloads.
pub fn needs(s: &Shell) -> crate::daemon::Needs {
    let page = Route::Settings.needs();
    let tab = state(s).needs();
    crate::daemon::Needs {
        downloads: page.downloads || tab.downloads,
        ..tab
    }
}

page_state!();

/// A warning that a device is needed, and where to get one: the devices,
/// or a virtual one to try with.
pub fn connect_el(s: impl Into<String>) -> El {
    threers::ui::view::vstack(
        widgets::Space::S,
        [
            widgets::warn_el(s),
            flow_el([
                button(Tab::Devices.label(), |s: &mut Shell| {
                    s.msg(Msg::Tab(Tab::Devices));
                    s.navigate(Route::Settings);
                }),
                button(Route::VirtualDevices.title(), |s: &mut Shell| {
                    s.navigate(Route::VirtualDevices);
                }),
            ]),
        ],
    )
    .alignment(threers::ui::view::HorizontalAlignment::Leading)
    .fill_width()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⌘1–⌘9 the first nine tabs, ⌘0 the tenth, ⌃⌘1… on; Advanced's only
    /// while it is open.
    #[test]
    fn digits_choose_the_visible_tabs() {
        let basic = visible_tabs(false);
        assert_eq!(tab_for_digit(false, 1, false), Some(basic[0]));
        assert_eq!(tab_for_digit(false, 0, false), Some(basic[9]));
        assert_eq!(tab_for_digit(false, 1, true), basic.get(10).copied());
        assert_eq!(tab_for_digit(false, 9, true), basic.get(18).copied());
        let all = visible_tabs(true);
        assert!(all.len() > basic.len() && all.starts_with(&basic));
        assert_eq!(shortcut_label(19), None);
        let (first, eleventh) = (shortcut_label(0).unwrap(), shortcut_label(10).unwrap());
        assert!(first.ends_with('1') && eleventh.ends_with('1') && first != eleventh);
        assert!(shortcut_label(9).unwrap().ends_with('0'));
    }

    #[test]
    fn groups_hold_every_tab_once() {
        let all: Vec<Tab> = GROUPS.iter().flat_map(|(_, tabs, _)| tabs.iter().copied()).collect();
        assert_eq!(all.len(), 25);
        for t in &all {
            assert_eq!(all.iter().filter(|x| *x == t).count(), 1, "{t:?}");
        }
    }

    #[test]
    fn hiding_advanced_leaves_an_advanced_tab() {
        let mut s = State::default();
        s.update(Msg::ToggleAdvanced);
        let sent = s.update(Msg::Tab(Tab::Umap));
        assert_eq!(sent.len(), 2, "config and backends: {sent:?}");
        s.update(Msg::ToggleAdvanced);
        assert_eq!(s.tab, Tab::Devices);
    }

    #[test]
    fn a_poll_does_not_overwrite_unapplied_edits() {
        let mut s = State::default();
        let cfg = serde_json::json!({ "n_epochs": 500 });
        s.receive(
            &[Fetched::Json {
                tag: umap::TAG,
                value: cfg.clone(),
            }],
            None,
        );
        s.update(Msg::Umap(umap::Msg::Set("n_epochs", serde_json::json!(800))));
        s.receive(
            &[Fetched::Json {
                tag: umap::TAG,
                value: cfg,
            }],
            None,
        );
        assert_eq!(s.umap.value.as_ref().unwrap()["n_epochs"], 800);
    }
}
