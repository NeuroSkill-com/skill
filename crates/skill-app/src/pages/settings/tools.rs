// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Tools: the chat's tools — which it may use, the search
//! provider, the web cache, how many rounds and calls, compression and
//! retries —, how the agent skills go into the prompt, and the skills
//! themselves (on or off, how often they are refreshed). A port of
//! ToolsTab.svelte; its calendar check is still the Tauri app's (it asks the
//! OS through the shell).
//!
//! The tools live under `tools` in the LLM config, which is sent back whole.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Edge, HorizontalAlignment, button, hstack, inset_group, text, text_field, vstack};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::pages::settings::llm::CONFIG_PATH;
use crate::shell::Shell;
use crate::widgets::{
    self, El, act, choices_el, end_row_el, muted_el, note_el, number_el, setting_el, small_el, toggle_el,
};

const T_CONFIG: &str = "tools.config";
const T_SKILLS: &str = "tools.skills";
const T_SYNC_ON_LAUNCH: &str = "tools.sync-on-launch";
const T_LAST_SYNC: &str = "tools.last-sync";
const T_CACHE_STATS: &str = "tools.cache-stats";
const T_CACHE_LIST: &str = "tools.cache-list";
const T_SYNCED: &str = "tools.synced";
pub const DISABLED_PATH: &str = "/v1/skills/disabled";

/// The per-tool switches, in the web tab's order; `true` = asks for care.
const TOOLS: [(&str, &str, bool); 9] = [
    ("date", "date", false),
    ("location", "location", false),
    ("web_search", "webSearch", false),
    ("web_fetch", "webFetch", false),
    // (off by default since it, with web search and fetch, cost the default
    // 0.8B model its answers; this switch is the way back on)
    ("skill_api", "skillApi", false),
    ("bash", "bash", true),
    ("read_file", "readFile", false),
    ("write_file", "writeFile", true),
    ("edit_file", "editFile", true),
];

/// How the skills go into the prompt, with what each costs (measured by
/// `cargo run -p skill-skills --example prompt_modes`, as on the web tab);
/// `true` = picks the skills for the question instead of listing them all.
const PROMPT_MODES: [(&str, u32, bool); 7] = [
    ("smart", 709, true),
    ("smart_grouped", 544, true),
    ("full", 3627, false),
    ("compact", 2426, false),
    ("grouped", 1731, false),
    ("brief", 1475, false),
    ("names_only", 267, false),
];

#[derive(Debug, Default)]
pub struct State {
    /// The whole LLM config.
    pub config: Option<Value>,
    pub skills: Option<Vec<Value>>,
    pub sync_on_launch: Option<bool>,
    pub last_sync: Option<f64>,
    pub syncing: bool,
    pub cache_stats: Option<Value>,
    pub cache_entries: Vec<Value>,
    /// The search provider's key and URL as typed, saved with Save.
    pub brave_key: String,
    pub searxng_url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// A value under `tools`, by its path (`["retry", "max_retries"]`).
    Set(Vec<&'static str>, Value),
    SaveProvider,
    Skill(String, bool),
    AllSkills(bool),
    RefreshEvery(i64),
    SyncOnLaunch(bool),
    SyncNow,
    ClearCache,
    RemoveDomain(String),
    RemoveEntry(String),
}

fn cache_reads() -> Vec<Fetch> {
    vec![
        Fetch::get("/v1/settings/web-cache/stats", T_CACHE_STATS),
        Fetch::get("/v1/settings/web-cache/list", T_CACHE_LIST),
    ]
}

fn skill_reads() -> Vec<Fetch> {
    vec![
        Fetch::get("/v1/skills/list", T_SKILLS),
        Fetch::get("/v1/skills/sync-on-launch", T_SYNC_ON_LAUNCH),
        Fetch::get("/v1/skills/last-sync", T_LAST_SYNC),
    ]
}

pub fn on_enter() -> Vec<Request> {
    let mut f = vec![Fetch::get(CONFIG_PATH, T_CONFIG)];
    f.extend(skill_reads());
    f.extend(cache_reads());
    f.into_iter().map(Request::Fetch).collect()
}

/// `v[path..]`, made as objects on the way if missing.
fn set_at(v: &mut Value, path: &[&str], x: Value) {
    let mut cur = v;
    for k in path {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = &mut cur[*k];
    }
    *cur = x;
}

impl State {
    fn tools(&self) -> Option<&Value> {
        self.config.as_ref().map(|c| &c["tools"])
    }

    /// The config with `tools[path]` set, saved whole.
    fn save(&mut self, path: &[&str], v: Value) -> Vec<Request> {
        let Some(cfg) = self.config.as_mut() else { return vec![] };
        let mut full = vec!["tools"];
        full.extend_from_slice(path);
        set_at(cfg, &full, v);
        vec![Request::post(CONFIG_PATH, cfg.clone())]
    }

    fn disabled(&self) -> Vec<String> {
        self.skills
            .iter()
            .flatten()
            .filter(|s| s["enabled"] == false)
            .filter_map(|s| s["name"].as_str().map(str::to_string))
            .collect()
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Set(path, v) => self.save(&path, v),
            Msg::SaveProvider => {
                let (key, url) = (self.brave_key.trim().to_string(), self.searxng_url.trim().to_string());
                let Some(cfg) = self.config.as_mut() else { return vec![] };
                set_at(cfg, &["tools", "web_search_provider", "brave_api_key"], json!(key));
                set_at(cfg, &["tools", "web_search_provider", "searxng_url"], json!(url));
                vec![Request::post(CONFIG_PATH, cfg.clone())]
            }
            Msg::Skill(name, on) => {
                for s in self.skills.iter_mut().flatten() {
                    if s["name"] == name.as_str() {
                        s["enabled"] = json!(on);
                    }
                }
                vec![Request::post(DISABLED_PATH, json!({ "values": self.disabled() }))]
            }
            Msg::AllSkills(on) => {
                for s in self.skills.iter_mut().flatten() {
                    s["enabled"] = json!(on);
                }
                vec![Request::post(DISABLED_PATH, json!({ "values": self.disabled() }))]
            }
            Msg::RefreshEvery(secs) => {
                // The daemon's own setting, and the config's copy of it (as the web tab).
                let mut out = vec![Request::post("/v1/skills/refresh-interval", json!({ "value": secs }))];
                out.extend(self.save(&["skills_refresh_interval_secs"], json!(secs)));
                out
            }
            Msg::SyncOnLaunch(on) => {
                self.sync_on_launch = Some(on);
                vec![Request::post("/v1/skills/sync-on-launch", json!({ "value": on }))]
            }
            Msg::SyncNow => {
                if self.syncing {
                    return vec![];
                }
                self.syncing = true;
                vec![
                    Request::post("/v1/skills/sync-now", json!({}))
                        .tagged(T_SYNCED)
                        .then(skill_reads()),
                ]
            }
            Msg::ClearCache => vec![Request::post("/v1/settings/web-cache/clear", json!({})).then(cache_reads())],
            Msg::RemoveDomain(d) => {
                vec![Request::post("/v1/settings/web-cache/remove-domain", json!({ "value": d })).then(cache_reads())]
            }
            Msg::RemoveEntry(k) => {
                vec![Request::post("/v1/settings/web-cache/remove-entry", json!({ "key": k })).then(cache_reads())]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Json { tag, value } => match *tag {
                    T_CONFIG => {
                        let p = &value["tools"]["web_search_provider"];
                        self.brave_key = p["brave_api_key"].as_str().unwrap_or("").to_string();
                        self.searxng_url = p["searxng_url"].as_str().unwrap_or("").to_string();
                        self.config = Some(value.clone());
                    }
                    T_SKILLS => self.skills = value.as_array().cloned(),
                    T_SYNC_ON_LAUNCH => self.sync_on_launch = value["value"].as_bool(),
                    T_LAST_SYNC => self.last_sync = value["value"].as_f64().filter(|t| *t > 0.0),
                    T_CACHE_STATS => self.cache_stats = Some(value.clone()),
                    T_CACHE_LIST => self.cache_entries = value.as_array().cloned().unwrap_or_default(),
                    _ => {}
                },
                Fetched::Called { tag: T_SYNCED, .. } => self.syncing = false,
                _ => {}
            }
        }
        if error.is_some_and(|e| e.contains("skills/sync-now")) {
            self.syncing = false;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub tools: Option<Value>,
    pub skills: Option<Vec<Value>>,
    pub sync_on_launch: bool,
    pub last_sync: Option<f64>,
    pub syncing: bool,
    pub cache_stats: Option<Value>,
    pub cache_entries: Vec<Value>,
}

pub fn model(s: &State) -> Model {
    Model {
        tools: s.tools().cloned(),
        skills: s.skills.clone(),
        sync_on_launch: s.sync_on_launch.unwrap_or(false),
        last_sync: s.last_sync,
        syncing: s.syncing,
        cache_stats: s.cache_stats.clone(),
        cache_entries: s.cache_entries.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Tools(m))
}

fn set(path: &[&'static str], v: Value) -> Action {
    msg(Msg::Set(path.to_vec(), v))
}

fn minutes(secs: i64) -> String {
    format!("{} {}", secs / 60, t("llm.tools.webCacheTtlMin"))
}

/// Chips for one value of a fixed list; the current one lit.
fn choose(now: Option<i64>, values: &[i64], label: impl Fn(i64) -> String, action: impl Fn(i64) -> Action) -> El {
    choices_el(
        values.iter().map(|v| (label(*v), action(*v))).collect(),
        now.and_then(|n| values.iter().position(|v| *v == n)),
    )
}

fn flag(tools: &Value, key: &str) -> bool {
    tools[key].as_bool().unwrap_or(false)
}

/// A setting by its keys (`desc` may be empty).
fn setting(name: &str, desc: &str, control: El) -> El {
    setting_el(&t(name), None, &widgets::t_opt(desc), control)
}

pub fn view(m: &Model) -> Vec<El> {
    let Some(tools) = &m.tools else {
        return vec![widgets::loading_el()];
    };
    let on = flag(tools, "enabled");
    let (search, fetch) = (flag(tools, "web_search"), flag(tools, "web_fetch"));
    let mut els = vec![which(tools)];
    if on && search {
        els.push(provider(tools));
    }
    if on && (search || fetch) {
        els.push(cache(m, tools));
    }
    if on {
        els.push(running(tools));
    }
    els.extend([prompt(tools), skills(m, tools)]);
    els
}

/// Which tools there are.
fn which(tools: &Value) -> El {
    let b = |k: &str| flag(tools, k);
    let mut c = vec![toggle_el(
        &t("llm.tools.enableAll"),
        &t("llm.tools.sectionDesc"),
        b("enabled"),
        set(&["enabled"], json!(!b("enabled"))),
    )];
    if b("enabled") {
        for (key, name, warn) in TOOLS {
            let desc = t(&format!("llm.tools.{name}Desc"));
            let desc = if warn {
                format!("{desc} {}", t("llm.tools.advancedHint"))
            } else {
                desc
            };
            let on = b(key);
            c.push(toggle_el(
                &t(&format!("llm.tools.{name}")),
                &desc,
                on,
                set(&[key], json!(!on)),
            ));
        }
        // What the heavy ones cost: each adds its description to every prompt.
        if ["web_search", "web_fetch", "skill_api"].iter().any(|k| b(k)) {
            c.push(muted_el(t("llm.tools.heavyToolsNote")));
        }
    }
    inset_group(t("llm.tools.section"), c)
}

/// Where the web is searched.
fn provider(tools: &Value) -> El {
    let backend = tools["web_search_provider"]["backend"].as_str().unwrap_or("duckduckgo");
    let backends = [("duckduckgo", "DuckDuckGo"), ("brave", "Brave"), ("searxng", "SearXNG")];
    let mut c = vec![
        muted_el(t("llm.tools.searchProviderDesc")),
        choices_el(
            backends
                .iter()
                .map(|(v, l)| (l.to_string(), set(&["web_search_provider", "backend"], json!(v))))
                .collect(),
            backends.iter().position(|(v, _)| *v == backend),
        ),
    ];
    let field = match backend {
        "brave" => Some((
            t("llm.tools.braveApiKey"),
            t("llm.tools.braveApiKeyDesc"),
            Binding::new(
                |s: &Shell| s.settings.tools.brave_key.clone(),
                |s: &mut Shell, v| s.settings.tools.brave_key = v,
            ),
        )),
        "searxng" => Some((
            t("llm.tools.searxngUrl"),
            t("llm.tools.searxngUrlDesc"),
            Binding::new(
                |s: &Shell| s.settings.tools.searxng_url.clone(),
                |s: &mut Shell, v| s.settings.tools.searxng_url = v,
            ),
        )),
        _ => None,
    };
    if let Some((name, desc, binding)) = field {
        c.push(setting_el(
            &name,
            None,
            &desc,
            widgets::roomy(hstack(
                widgets::Space::S,
                [
                    text_field(name.clone(), binding)
                        .on_submit(act(msg(Msg::SaveProvider)))
                        .fill_width(),
                    button(t("common.save"), act(msg(Msg::SaveProvider))).button_style(ButtonKind::Primary),
                ],
            )),
        ));
    }
    inset_group(t("llm.tools.searchProvider"), c)
}

/// What was fetched, kept.
fn cache(m: &Model, tools: &Value) -> El {
    let wc = &tools["web_cache"];
    let on = wc["enabled"].as_bool().unwrap_or(true);
    let mut c = vec![toggle_el(
        &t("llm.tools.webCache"),
        &t("llm.tools.webCacheDesc"),
        on,
        set(&["web_cache", "enabled"], json!(!on)),
    )];
    if on {
        c.push(setting(
            "llm.tools.webCacheSearchTtl",
            "",
            choose(wc["search_ttl_secs"].as_i64(), &[300, 900, 1800, 3600], minutes, |v| {
                set(&["web_cache", "search_ttl_secs"], json!(v))
            }),
        ));
        c.push(setting(
            "llm.tools.webCacheFetchTtl",
            "",
            choose(
                wc["fetch_ttl_secs"].as_i64(),
                &[1800, 3600, 7200, 14400],
                minutes,
                |v| set(&["web_cache", "fetch_ttl_secs"], json!(v)),
            ),
        ));
    }
    let entries = m
        .cache_stats
        .as_ref()
        .and_then(|s| s["total_entries"].as_u64())
        .unwrap_or(0);
    if entries == 0 {
        c.push(muted_el(t("llm.tools.webCacheEmpty")));
    } else {
        let bytes = m
            .cache_stats
            .as_ref()
            .and_then(|s| s["total_bytes"].as_u64())
            .unwrap_or(0);
        c.push(
            hstack(
                widgets::Space::M,
                [
                    text(format!(
                        "{} ({})",
                        tf("llm.tools.webCacheEntries", &[("n", &entries.to_string())]),
                        crate::format::bytes(bytes)
                    ))
                    .fill_width(),
                    button(t("llm.tools.webCacheClearAll"), act(msg(Msg::ClearCache)))
                        .button_style(ButtonKind::DestructivePlain),
                ],
            )
            .fill_width(),
        );
    }
    for e in &m.cache_entries {
        let kind = t(if e["kind"] == "search" {
            "llm.tools.webCacheSearch"
        } else {
            "llm.tools.webCacheFetch"
        });
        let mut row = vec![
            small_el(kind),
            text(e["label"].as_str().unwrap_or(""))
                .css("font-size: 12px")
                .wraps()
                .fill_width(),
        ];
        let domain = e["domain"].as_str().unwrap_or("").to_string();
        if !domain.is_empty() {
            row.push(button(domain.clone(), act(msg(Msg::RemoveDomain(domain)))).button_style(ButtonKind::Plain));
        }
        let key = e["key"].as_str().unwrap_or("").to_string();
        row.push(button("×", act(msg(Msg::RemoveEntry(key)))).button_style(ButtonKind::DestructivePlain));
        c.push(hstack(widgets::Space::S, row).fill_width());
    }
    inset_group(t("llm.tools.webCache"), c)
}

/// How tools run.
fn running(tools: &Value) -> El {
    let mode = tools["execution_mode"].as_str().unwrap_or("parallel");
    let modes = ["parallel", "sequential"];
    let cc = &tools["context_compression"];
    let level = cc["level"].as_str().unwrap_or("normal");
    let levels = [
        ("off", "compressionOff"),
        ("normal", "compressionNormal"),
        ("aggressive", "compressionAggressive"),
    ];
    let mut c = vec![
        setting(
            "llm.tools.executionMode",
            "",
            choices_el(
                modes
                    .iter()
                    .map(|v| (t(&format!("llm.tools.{v}")), set(&["execution_mode"], json!(v))))
                    .collect(),
                modes.iter().position(|v| *v == mode),
            ),
        ),
        setting(
            "llm.tools.maxRounds",
            "llm.tools.maxRoundsDesc",
            choose(
                tools["max_rounds"].as_i64(),
                &[1, 3, 5, 10, 15],
                |v| v.to_string(),
                |v| set(&["max_rounds"], json!(v)),
            ),
        ),
        setting(
            "llm.tools.maxCallsPerRound",
            "llm.tools.maxCallsPerRoundDesc",
            choose(
                tools["max_calls_per_round"].as_i64(),
                &[1, 2, 4, 8],
                |v| v.to_string(),
                |v| set(&["max_calls_per_round"], json!(v)),
            ),
        ),
        setting(
            "llm.tools.contextCompression",
            "llm.tools.contextCompressionDesc",
            choices_el(
                levels
                    .iter()
                    .map(|(v, k)| {
                        (
                            t(&format!("llm.tools.{k}")),
                            set(&["context_compression", "level"], json!(v)),
                        )
                    })
                    .collect(),
                levels.iter().position(|(v, _)| *v == level),
            ),
        ),
    ];
    if level != "off" {
        let auto = |v: i64| {
            if v == 0 {
                t("llm.tools.zeroAutoLabel")
            } else {
                v.to_string()
            }
        };
        for (key, label, step, max) in [
            ("max_search_results", "llm.tools.maxSearchResults", 1, 20),
            ("max_result_chars", "llm.tools.maxResultChars", 500, 32_000),
        ] {
            let v = cc[key].as_i64().unwrap_or(0);
            c.push(setting(
                label,
                "",
                number_el(v, &auto(v), (step, 0, max), move |x| {
                    set(&["context_compression", key], json!(x))
                }),
            ));
        }
    }
    c.push(setting(
        "llm.tools.retryMaxRetries",
        "llm.tools.retryMaxRetriesDesc",
        choose(
            tools["retry"]["max_retries"].as_i64(),
            &[0, 1, 2, 3],
            |v| v.to_string(),
            |v| set(&["retry", "max_retries"], json!(v)),
        ),
    ));
    c.push(setting(
        "llm.tools.retryBaseDelay",
        "llm.tools.retryBaseDelayDesc",
        choose(
            tools["retry"]["base_delay_ms"].as_i64(),
            &[500, 1000, 2000, 3000],
            |v| format!("{v} {}", t("llm.tools.retryMs")),
            |v| set(&["retry", "base_delay_ms"], json!(v)),
        ),
    ));
    inset_group(t("llm.tools.advanced"), c)
}

/// How much of the skills the prompt has.
fn prompt(tools: &Value) -> El {
    let b = |k: &str| flag(tools, k);
    let now = tools["skill_prompt_mode"].as_str().unwrap_or("smart");
    let mut c = vec![muted_el(t("llm.tools.skillPromptIntro"))];
    for (i, (id, tokens, selects)) in PROMPT_MODES.iter().enumerate() {
        if i == 0 || PROMPT_MODES[i - 1].2 != *selects {
            let group = t(if *selects {
                "llm.tools.skillModeGroupSelects"
            } else {
                "llm.tools.skillModeGroupAll"
            });
            c.push(
                text(group)
                    .css("font-size: 11px")
                    .foreground(Token::SecondaryText)
                    .padding_edges(Edge::Top, widgets::Space::XS),
            );
        }
        let on = *id == now;
        let name = t(&format!("llm.tools.skillMode.{id}"));
        let choose_it = set(&["skill_prompt_mode"], json!(id));
        c.push(
            vstack(
                widgets::Space::XXS,
                [
                    hstack(
                        widgets::Space::S,
                        [
                            text(name.clone()).bold().wraps().fill_width(),
                            small_el(format!("≈{tokens} {}", t("llm.tools.skillModeTokens"))),
                        ],
                    )
                    .fill_width(),
                    note_el(
                        format!("+ {}", t(&format!("llm.tools.skillMode.{id}.pro"))),
                        Token::Success,
                    ),
                    note_el(
                        format!("− {}", t(&format!("llm.tools.skillMode.{id}.con"))),
                        Token::Text,
                    )
                    .modify(widgets::warn_tone),
                ],
            )
            .alignment(HorizontalAlignment::Leading)
            .modify(|e| widgets::choice(e, name, on, Some(choose_it))),
        );
    }
    let selecting = PROMPT_MODES.iter().any(|(id, _, s)| *id == now && *s);
    let semantic = b("semantic_skill_selection");
    let desc = t(if selecting {
        "llm.tools.semanticSkillsDesc"
    } else {
        "llm.tools.semanticSkillsInactive"
    });
    c.push(
        toggle_el(
            &t("llm.tools.semanticSkills"),
            &desc,
            semantic,
            set(&["semantic_skill_selection"], json!(!semantic)),
        )
        .disabled(!selecting),
    );
    inset_group(t("llm.tools.skillPromptSection"), c)
}

/// The skills, each to turn off.
fn skills(m: &Model, tools: &Value) -> El {
    let every = tools["skills_refresh_interval_secs"].as_i64();
    let last = m
        .last_sync
        .and_then(crate::format::datetime)
        .unwrap_or_else(|| t("llm.tools.skillsNeverSynced"));
    let sync_label = t(if m.syncing {
        "llm.tools.skillsSyncing"
    } else {
        "llm.tools.skillsSyncNow"
    });
    let mut c = vec![
        muted_el(t("llm.tools.skillsSectionDesc")),
        setting(
            "llm.tools.skillsRefresh",
            "llm.tools.skillsRefreshDesc",
            choose(
                every,
                &[0, 43_200, 86_400, 604_800],
                |v| {
                    t(match v {
                        0 => "llm.tools.skillsRefreshOff",
                        43_200 => "llm.tools.skillsRefresh12h",
                        86_400 => "llm.tools.skillsRefresh24h",
                        _ => "llm.tools.skillsRefresh7d",
                    })
                },
                |v| msg(Msg::RefreshEvery(v)),
            ),
        ),
        toggle_el(
            &t("llm.tools.skillsSyncOnLaunch"),
            &t("llm.tools.skillsSyncOnLaunchDesc"),
            m.sync_on_launch,
            msg(Msg::SyncOnLaunch(!m.sync_on_launch)),
        ),
        hstack(
            widgets::Space::M,
            [
                text(format!("{}: {last}", t("llm.tools.skillsLastSync")))
                    .foreground(Token::SecondaryText)
                    .wraps()
                    .fill_width(),
                button(sync_label, act(msg(Msg::SyncNow))).disabled(m.syncing),
            ],
        )
        .fill_width(),
    ];
    match &m.skills {
        None => c.push(muted_el(t("llm.tools.skillsLoading"))),
        Some(list) if list.is_empty() => c.push(muted_el(t("llm.tools.skillsNone"))),
        Some(list) => {
            c.push(end_row_el([
                button(t("llm.tools.skillsEnableAll"), act(msg(Msg::AllSkills(true)))).button_style(ButtonKind::Plain),
                button(t("llm.tools.skillsDisableAll"), act(msg(Msg::AllSkills(false))))
                    .button_style(ButtonKind::Plain),
            ]));
            for sk in list {
                let name = sk["name"].as_str().unwrap_or("").to_string();
                let on = sk["enabled"].as_bool().unwrap_or(true);
                c.push(toggle_el(
                    &name,
                    sk["description"].as_str().unwrap_or(""),
                    on,
                    msg(Msg::Skill(name.clone(), !on)),
                ));
            }
        }
    }
    inset_group(t("llm.tools.skillsSection"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> State {
        let mut s = State::default();
        s.receive(
            &[
                Fetched::Json {
                    tag: T_CONFIG,
                    value: json!({ "model_path": "keep.gguf", "tools": { "enabled": true, "retry": { "max_retries": 2 } } }),
                },
                Fetched::Json {
                    tag: T_SKILLS,
                    value: json!([{ "name": "a", "enabled": true }, { "name": "b", "enabled": false }]),
                },
            ],
            None,
        );
        s
    }

    #[test]
    fn a_tool_setting_saves_the_whole_llm_config() {
        let mut s = loaded();
        let sent = s.update(Msg::Set(vec!["retry", "base_delay_ms"], json!(500)));
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, CONFIG_PATH);
        assert_eq!(body["model_path"], "keep.gguf", "the rest of the config survives");
        assert_eq!(
            body["tools"]["retry"],
            json!({ "max_retries": 2, "base_delay_ms": 500 })
        );
        let sent = s.update(Msg::Set(vec!["web_cache", "enabled"], json!(false)));
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!()
        };
        assert_eq!(body["tools"]["web_cache"]["enabled"], false, "made where missing");
    }

    #[test]
    fn skills_are_switched_by_the_list_of_those_off() {
        let mut s = loaded();
        let sent = s.update(Msg::Skill("a".into(), false));
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, DISABLED_PATH);
        assert_eq!(*body, json!({ "values": ["a", "b"] }));
        let sent = s.update(Msg::AllSkills(true));
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!()
        };
        assert_eq!(*body, json!({ "values": [] }));
    }

    #[test]
    fn the_refresh_interval_goes_to_the_daemon_and_the_config() {
        let mut s = loaded();
        let sent = s.update(Msg::RefreshEvery(43_200));
        let paths: Vec<_> = sent
            .iter()
            .map(|r| match r {
                Request::Call { path, .. } => path.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(paths, ["/v1/skills/refresh-interval", CONFIG_PATH]);
    }
}
