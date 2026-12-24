// SPDX-License-Identifier: GPL-3.0-only
//! ⌘K: every screen, every Settings tab and the theme, found by typing (the
//! web app's command palette).

use threers::ui::input::Input;
use threers::ui::palette::{Command, PaletteWords, open_palette_in};
use threers::ui::{NodeId, Ui};

use crate::i18n::{language, t};
use crate::pages::settings::{self, Tab};
use crate::pages::{Action, Route};
use crate::shell::Shell;

const THEME: &str = "theme";

/// The other words for `about`, in the language and in English.
fn keywords(about: &str) -> String {
    let key = format!("cmdK.kw.{about}");
    [language().as_str(), "en"]
        .iter()
        .filter_map(|l| skill_i18n::lookup(l, &key))
        .collect::<Vec<_>>()
        .join(" ")
}

fn about(r: Route) -> &'static str {
    match r {
        Route::Dashboard => "live",
        Route::Chat => "chat",
        Route::History => "history",
        Route::Search => "search",
        Route::Labels => "labels",
        Route::Label => "label",
        Route::Compare => "compare",
        Route::Calibration => "calibration",
        Route::Ssvep => "ssvep",
        Route::Settings => "settings",
        Route::Help => "help",
        Route::Onboarding => "onboarding",
        _ => "",
    }
}

/// The chord that opens it, as this keyboard writes it.
pub fn chord() -> &'static str {
    if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl+K" }
}

fn commands() -> Vec<Command> {
    let command = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
    // In ⌘1…⌘9's order (`Route::numbered`), so the numbers shown are the keys.
    let screens = Route::numbered()
        .into_iter()
        .chain([Route::Label, Route::Montage, Route::Onboarding])
        .enumerate()
        .map(|(i, r)| {
            let c = Command::new(format!("screen:{}", r.web_route()), r.title()).keywords(keywords(about(r)));
            // As the window's keys have it: the first nine by number.
            if i < 9 {
                c.shortcut(format!("{command}{}", i + 1))
            } else {
                c
            }
        });
    let tabs = settings::all_tabs().map(|tab: Tab| {
        let label = format!("{} › {}", Route::Settings.title(), tab.label());
        Command::new(format!("tab:{}", tab.id()), label).keywords(tab.id())
    });
    let dark = crate::widgets::color::is_light();
    let theme = Command::new(THEME, t(if dark { "app.theme.dark" } else { "app.theme.light" }));
    screens.chain(tabs).chain([theme]).collect()
}

fn run(s: &mut Shell, id: &str) {
    match id.split_once(':') {
        Some(("screen", path)) => {
            if let Some(r) = Route::parse(path) {
                s.navigate(r);
            }
        }
        Some((_, id)) => {
            if let Some(tab) = Tab::parse(id) {
                s.settings_msg(settings::Msg::Tab(tab));
                s.navigate(Route::Settings);
            }
        }
        None => s.perform(Action::ToggleTheme),
    }
}

pub fn open(ui: &mut Ui, input: &mut Input<Shell>, shell: &mut Shell) -> NodeId {
    let words = PaletteWords {
        title: t("cmdK.title"),
        placeholder: t("cmdK.placeholder"),
        none: t("cmdK.noResults"),
    };
    open_palette_in(ui, input, shell, commands(), words, |s, _, id| run(s, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_goes_somewhere_and_once() {
        let all = commands();
        for c in &all {
            match c.id.split_once(':') {
                Some(("screen", path)) => assert!(Route::parse(path).is_some(), "{path}"),
                Some((_, id)) => assert!(Tab::parse(id).is_some(), "{id}"),
                None => assert_eq!(c.id, THEME),
            }
            assert!(!c.label.is_empty());
        }
        let mut ids: Vec<_> = all.iter().map(|c| &c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
    }

    /// ⌘2 is the title bar's second screen (Find), and the palette says so.
    #[test]
    fn numbers_follow_the_title_bar() {
        let n = Route::numbered();
        assert_eq!(&n[..4], &crate::shell::MAIN);
        assert_eq!(n.len(), Route::ALL.len());
        let all = commands();
        let second = all
            .iter()
            .find(|c| c.id == format!("screen:{}", Route::Search.web_route()))
            .unwrap();
        assert!(
            second.shortcut.as_deref().is_some_and(|k| k.ends_with('2')),
            "{:?}",
            second.shortcut
        );
    }
}
