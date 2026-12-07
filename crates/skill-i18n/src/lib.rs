// SPDX-License-Identifier: GPL-3.0-only
//! NeuroSkill's translations, read from their `.ts` files (`i18n/<lang>/`,
//! embedded by build.rs): `t("downloads.pause")` is the string in the
//! current language, else English, else the key itself. One table for the
//! app and the daemon inside it, so the daemon's own words (its
//! notifications) follow the language the app is shown in.
//!
//! The language is English until [`set_language`]; the app sets the user's
//! (choosing it, plurals, fonts and direction are the app's, with its UI).

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/i18n_files.rs"));
}

#[cfg(test)]
type Table = HashMap<&'static str, HashMap<String, String>>;

/// Each language's table, read from its files the first time it is asked
/// for: starting the app reads its own language's (and English when a key
/// is missing), not all nine.
fn lazy() -> &'static HashMap<&'static str, OnceLock<HashMap<String, String>>> {
    static LAZY: OnceLock<HashMap<&'static str, OnceLock<HashMap<String, String>>>> = OnceLock::new();
    LAZY.get_or_init(|| {
        embedded::FILES
            .iter()
            .map(|&(lang, _)| (lang, OnceLock::new()))
            .collect()
    })
}

fn parsed(lang: &str) -> Option<&'static HashMap<String, String>> {
    let (&lang, cell) = lazy().get_key_value(lang)?;
    Some(cell.get_or_init(|| {
        let mut t = HashMap::new();
        for &(l, src) in embedded::FILES.iter().filter(|(l, _)| *l == lang) {
            let _ = l;
            t.extend(parse(src));
        }
        t
    }))
}

/// Every language's table, all read (for checking them against each other).
#[cfg(test)]
fn tables() -> &'static Table {
    static ALL: OnceLock<Table> = OnceLock::new();
    ALL.get_or_init(|| lazy().keys().filter_map(|&l| Some((l, parsed(l)?.clone()))).collect())
}

static LANGUAGE: RwLock<String> = RwLock::new(String::new());

/// The languages there are translations for, sorted by code.
pub fn languages() -> Vec<String> {
    let mut l: Vec<String> = lazy().keys().map(|k| k.to_string()).collect();
    l.sort();
    l
}

/// The language strings are looked up in: the one set, else English.
pub fn language() -> String {
    LANGUAGE
        .read()
        .ok()
        .filter(|l| !l.is_empty())
        .map_or_else(|| "en".into(), |l| l.clone())
}

/// Switches language; `false` (and no change) when there is no translation.
pub fn set_language(code: &str) -> bool {
    if !lazy().contains_key(code) {
        return false;
    }
    if let Ok(mut l) = LANGUAGE.write() {
        *l = code.to_string();
    }
    true
}

/// Every key and its text in `lang`, if there is that translation.
pub fn table(lang: &str) -> Option<&'static HashMap<String, String>> {
    parsed(lang)
}

/// `key`'s text in `lang` itself, if it has one (no English stand-in).
pub fn lookup(lang: &str, key: &str) -> Option<&'static str> {
    table(lang).and_then(|m| m.get(key)).map(String::as_str)
}

/// `key` in the current language, else English, else the key itself.
pub fn t(key: &str) -> String {
    t_in(&language(), key)
}

/// [`t`] in `lang` rather than the current language.
pub fn t_in(lang: &str, key: &str) -> String {
    lookup(lang, key)
        .or_else(|| lookup("en", key))
        .map_or_else(|| key.to_string(), str::to_string)
}

/// `t(key)` with `{name}` placeholders filled in, as `t(key, {name})` does.
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    fill(t(key), args)
}

/// [`tf`] in `lang` rather than the current language.
pub fn tf_in(lang: &str, key: &str, args: &[(&str, &str)]) -> String {
    fill(t_in(lang, key), args)
}

/// `text` with each `{name}` of `args` replaced by its value.
pub fn fill(mut text: String, args: &[(&str, &str)]) -> String {
    for (name, value) in args {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

/// Every `"key": "value"` (or `'value'`, `` `value` ``, or the value on the next line) in a
/// translation module. Comments and anything else are skipped.
fn parse(src: &str) -> Vec<(String, String)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b'"' | b'\'' | b'`' => {
                // A stray quote (not a string) is skipped, not fatal.
                let Some((key, after)) = string_at(src, i) else {
                    i += 1;
                    continue;
                };
                i = skip_ws(b, after);
                if b.get(i) == Some(&b':') {
                    i = skip_ws(b, i + 1);
                    if matches!(b.get(i), Some(b'"' | b'\'' | b'`'))
                        && let Some((value, after)) = string_at(src, i)
                    {
                        out.push((key, value));
                        i = after;
                    }
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// The JS string literal starting at `start` (`"`, `'` or a backtick
/// template without `${}`), unescaped, and the index after its closing quote.
fn string_at(src: &str, start: usize) -> Option<(String, usize)> {
    let quote = src.as_bytes()[start] as char;
    let mut out = String::new();
    let mut chars = src[start + 1..].char_indices();
    while let Some((j, c)) = chars.next() {
        match c {
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = (0..4).filter_map(|_| chars.next().map(|(_, c)| c)).collect();
                    out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                }
                other => out.push(other),
            },
            c if c == quote => return Some((out, start + 1 + j + 1)),
            '\n' if quote != '`' => return None,
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `{name}` placeholders of `text`, sorted.
    fn placeholders(text: &str) -> Vec<&str> {
        let mut out: Vec<&str> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// A translation fills in the same `{name}`s as English: one that drops
    /// or renames one shows a raw `{name}` (or loses the value).
    #[test]
    fn translations_have_englishs_placeholders() {
        let en = &tables()["en"];
        let mut wrong = vec![];
        for lang in languages() {
            for (key, text) in &tables()[lang.as_str()] {
                // (one of something may be said in words, with no number)
                let said = |t: &'static str| {
                    let mut p = placeholders(t);
                    p.retain(|n| !(key.ends_with(".one") && *n == "n"));
                    p
                };
                if let Some(english) = en.get(key)
                    && said(text) != said(english)
                {
                    wrong.push(format!("{lang} {key}: {text}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn parses_the_shapes_the_files_use() {
        let src = r#"
// comment "not": "this"
const ui: Record<string, string> = {
  "a.b": "Plain",
  "a.c":
    'Next line with "quotes" and \'escapes\'',
  "a.d": "Tab\tand \u00e9",
  "a.e": `Back "tick"`,
};
"#;
        let m: HashMap<_, _> = parse(src).into_iter().collect();
        assert_eq!(m["a.b"], "Plain");
        assert_eq!(m["a.c"], "Next line with \"quotes\" and 'escapes'");
        assert_eq!(m["a.d"], "Tab\tand é");
        assert_eq!(m["a.e"], "Back \"tick\"");
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn the_real_tables_load_with_english_complete() {
        let tables = tables();
        assert!(tables["en"].len() > 3000, "{}", tables["en"].len());
        assert_eq!(tables["en"]["downloads.pause"], "Pause");
        for lang in ["de", "fr", "ja", "zh"] {
            assert!(tables.contains_key(lang), "{lang}");
        }
        assert_eq!(t("no.such.key"), "no.such.key");
    }

    /// Every key line (`  "key":`) is parsed, in every language: a value the
    /// parser can't read would drop its key here. Distinct keys, as a few are
    /// in two files of a language (with the same text).
    #[test]
    fn no_key_is_lost() {
        let mut keys: HashMap<&str, std::collections::HashSet<&str>> = HashMap::new();
        for &(lang, src) in embedded::FILES {
            for l in src.lines() {
                let l = l.trim_start();
                if let Some(rest) = l.strip_prefix('"')
                    && let Some(end) = rest.find('"')
                    && rest[end + 1..].starts_with(':')
                {
                    keys.entry(lang).or_default().insert(&rest[..end]);
                }
            }
        }
        assert!(keys.len() >= 9, "{:?}", keys.keys());
        for (lang, k) in keys {
            let parsed = &tables()[lang];
            let mut missing: Vec<_> = k.iter().filter(|key| !parsed.contains_key(**key)).collect();
            missing.sort();
            assert!(
                missing.is_empty(),
                "{lang}: {} keys not parsed: {missing:?}",
                missing.len()
            );
        }
    }
}
