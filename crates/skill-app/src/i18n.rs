// SPDX-License-Identifier: GPL-3.0-only
//! The app's side of the translations (`skill-i18n` keeps them): which
//! language to start in, telling threers (its own words, the font for the
//! script), the way the language reads, and counted phrases by its plural
//! rules.

pub use skill_i18n::{language, languages, t, tf};

/// Starts in the user's language: `SKILL_LANG`, else the first of their
/// languages (the system's preferred ones; `LANGUAGE`/`LANG` on Linux) there
/// is a translation for, else English. `pt-BR` takes `pt`, `zh-Hant` `zh`.
pub fn init() {
    let have = languages();
    let have: Vec<&str> = have.iter().map(String::as_str).collect();
    let wanted: Vec<String> = std::env::var("SKILL_LANG")
        .ok()
        .filter(|v| !v.is_empty())
        .into_iter()
        .chain(threers::ui::i18n::system_languages())
        .collect();
    set_language(threers::ui::i18n::best_match(&have, &wanted).unwrap_or("en"));
}

/// Tells threers the language: its own words (the menu over selected
/// text, Back) follow it, and the face for its script (Japanese, Korean,
/// Chinese, Hebrew) joins the UI face's fallbacks, so its letters draw.
fn announce(code: &str) {
    threers::ui::i18n::set_language(code);
    threers::CaptionFont::use_system_fallback_for(code);
}

/// Switches language (the app's words, threers' and the font); `false`
/// (and no change) when there is no translation.
pub fn set_language(code: &str) -> bool {
    let known = skill_i18n::set_language(code);
    if known {
        announce(code);
    }
    known
}

/// Which way the language reads, as its translation says (`lang.dir`).
pub fn direction() -> threers::ui::environment::LayoutDirection {
    use threers::ui::environment::LayoutDirection;
    if t("lang.dir") == "rtl" {
        LayoutDirection::RightToLeft
    } else {
        LayoutDirection::LeftToRight
    }
}

/// `tf` for a count `n` (`{n}` in the text): the form the language's
/// plural rules pick for `n` — `key.one`, `key.few`, `key.many`, … (as
/// threers' `i18n::category` names them) — else `key.other`, else English's
/// form, else `key` itself. Ukrainian has one/few/many, Japanese only other.
pub fn tp(key: &str, n: u64, args: &[(&str, &str)]) -> String {
    use skill_i18n::lookup;
    let form = |lang: &str| threers::ui::i18n::category(lang, n).as_str();
    let lang = language();
    let text = lookup(&lang, &format!("{key}.{}", form(&lang)))
        .or_else(|| lookup(&lang, &format!("{key}.other")))
        .or_else(|| lookup("en", &format!("{key}.{}", form("en"))))
        .or_else(|| lookup("en", &format!("{key}.other")))
        .map_or_else(|| t(key), str::to_string);
    skill_i18n::fill(text, &[args, &[("n", &n.to_string())]].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key the code asks for by name (`t("…")`, `tf("…"`, `tp("…"`,
    /// the daemon's `notice("…"`)
    /// is in the English translation (a plural one as `key.other`), so a
    /// typo cannot show a raw key.
    #[test]
    fn every_key_the_code_names_exists() {
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(std::fs::read_to_string(&p).unwrap());
                }
            }
        }
        let mut sources = vec![];
        // The app's code, and the daemon's (its notifications).
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for dir in ["skill-app/src", "skill-daemon/src"] {
            walk(&crates.join(dir), &mut sources);
        }
        let en = skill_i18n::table("en").unwrap();
        let mut missing = vec![];
        for src in &sources {
            // The code, not its tests (they make keys up on purpose).
            let code = src.split("#[cfg(test)]").next().unwrap_or("");
            for call in ["t(\"", "tf(\"", "tp(\"", "notice(\""] {
                for rest in code.split(call).skip(1) {
                    let key = rest.split('"').next().unwrap_or("");
                    let named = !key.is_empty() && key.contains('.') && !key.contains(['{', ' ']);
                    if named && !en.contains_key(key) && !en.contains_key(&format!("{key}.other")) {
                        missing.push(key.to_string());
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "keys not in en: {missing:?}");
    }

    /// Every translation draws in letters, not boxes: with its language's
    /// face behind the UI face (Japanese, Korean, Chinese, Hebrew) and colour
    /// emoji, the UI has a glyph for each character of every string.
    #[cfg(target_os = "macos")]
    #[test]
    fn every_translation_has_its_letters() {
        crate::widgets::use_app_font();
        for lang in languages() {
            announce(&lang);
            let ui = threers::CaptionFont::ui();
            let mut missing: Vec<char> = skill_i18n::table(&lang)
                .unwrap()
                .values()
                .flat_map(|v| v.chars())
                // Joiners and variation selectors draw as nothing.
                .filter(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}'))
                .filter(|c| !ui.can_draw(*c))
                .collect();
            missing.sort_unstable();
            missing.dedup();
            assert!(missing.is_empty(), "{lang}: no glyph for {missing:?}");
        }
    }
}
