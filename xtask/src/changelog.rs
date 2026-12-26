// SPDX-License-Identifier: GPL-3.0-only
//! Changelog fragments (changes/unreleased/*.md) → changes/releases/<version>.md
//! → CHANGELOG.md. See changes/README.md.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Result};
use regex::Regex;

use crate::util::{self, read, write};
use crate::version::Version;

pub const UNRELEASED_DIR: &str = "changes/unreleased";
pub const RELEASES_DIR: &str = "changes/releases";
const CHANGELOG_PATH: &str = "CHANGELOG.md";

const HEADER: &str = "# Changelog

All notable changes to NeuroSkill™ are documented here.
Pending changes live as fragments in [`changes/unreleased/`](changes/unreleased/).
Past releases are archived in [`changes/releases/`](changes/releases/).

---

## [Unreleased]
";

/// Valid categories, in display order.
pub const CATEGORY_ORDER: [&str; 12] = [
    "Features",
    "Performance",
    "Bugfixes",
    "Refactor",
    "Build",
    "CLI",
    "UI",
    "LLM",
    "Server",
    "i18n",
    "Docs",
    "Dependencies",
];

/// How many releases CHANGELOG.md holds in full; older ones are linked to their
/// file under changes/releases/ (inlining all of them made a 590 KB page).
const INLINE_RELEASES: usize = 20;

pub fn canonical_category(name: &str) -> Option<&'static str> {
    CATEGORY_ORDER
        .iter()
        .copied()
        .find(|c| c.eq_ignore_ascii_case(name.trim()))
}

fn category_rank(name: &str) -> usize {
    CATEGORY_ORDER
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or(CATEGORY_ORDER.len())
}

struct Section {
    category: &'static str,
    body: String,
    bullets: usize,
}

/// Text after each `### ` that starts a line (anything before the first one
/// counts as a section too, so a preamble fails as an unknown category).
fn split_sections(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if let Some(rest) = line.strip_prefix("### ") {
            if i > 0 || !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur.push_str(rest);
        } else {
            cur.push_str(line);
        }
    }
    out.push(cur);
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

fn parse_fragment(file: &str, content: &str) -> (Vec<String>, Vec<Section>, usize) {
    let mut errors = vec![];
    let trimmed = content.trim();
    if trimmed.is_empty() {
        errors.push(format!("{file}: file is empty"));
        return (errors, vec![], 0);
    }
    let raw = split_sections(trimmed);
    if raw.is_empty() {
        errors.push(format!("{file}: missing category heading(s). Use `### <Category>`."));
        return (errors, vec![], 0);
    }
    let mut sections = vec![];
    let mut bullet_count = 0;
    for r in raw {
        let Some(nl) = r.find('\n') else {
            errors.push(format!("{file}: section has heading but no body: `{}`", r.trim()));
            continue;
        };
        let raw_cat = r[..nl].trim();
        let Some(category) = canonical_category(raw_cat) else {
            errors.push(format!(
                "{file}: unknown category `{raw_cat}`. Allowed: {}",
                CATEGORY_ORDER.join(", ")
            ));
            continue;
        };
        let body = r[nl + 1..].trim().to_string();
        if body.is_empty() {
            errors.push(format!("{file}: category `{category}` is empty"));
            continue;
        }
        let bullets = body.split('\n').filter(|l| l.trim_start().starts_with("- ")).count();
        if bullets == 0 {
            errors.push(format!(
                "{file}: category `{category}` must contain at least one `- ` bullet"
            ));
            continue;
        }
        bullet_count += bullets;
        sections.push(Section {
            category,
            body,
            bullets,
        });
    }
    if sections.is_empty() || bullet_count == 0 {
        errors.push(format!("{file}: no valid changelog bullet entries found"));
    }
    (errors, sections, bullet_count)
}

pub struct Validation {
    pub files: Vec<String>,
    pub entries: usize,
    /// (category, bullets), in the order first seen.
    pub counts: Vec<(&'static str, usize)>,
}

fn unreleased_files() -> Vec<String> {
    let Ok(rd) = fs::read_dir(UNRELEASED_DIR) else {
        return vec![];
    };
    let mut files: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".md"))
        .collect();
    files.sort();
    files
}

/// Validate every unreleased fragment; Err lists every problem.
pub fn validate_unreleased() -> Result<Validation> {
    let files = unreleased_files();
    let mut counts: Vec<(&'static str, usize)> = vec![];
    let mut errors = vec![];
    let mut entries = 0;
    for f in &files {
        let (errs, sections, bullets) = parse_fragment(f, &read(Path::new(UNRELEASED_DIR).join(f))?);
        if !errs.is_empty() {
            errors.extend(errs);
            continue;
        }
        entries += bullets;
        for s in sections {
            match counts.iter_mut().find(|(c, _)| *c == s.category) {
                Some((_, n)) => *n += s.bullets,
                None => counts.push((s.category, s.bullets)),
            }
        }
    }
    if !errors.is_empty() {
        bail!("Invalid changelog fragment(s):\n- {}", errors.join("\n- "));
    }
    Ok(Validation { files, entries, counts })
}

/// `### bugfixes` → `### Bugfixes`; unknown categories are left for validation.
pub fn normalize_category_casing() -> Result<Vec<String>> {
    let re = Regex::new(r"(?m)^###\s+(.+)$").unwrap();
    let mut changed = vec![];
    for f in unreleased_files() {
        let path = Path::new(UNRELEASED_DIR).join(&f);
        let original = read(&path)?;
        let normalized = re.replace_all(&original, |c: &regex::Captures| match canonical_category(&c[1]) {
            Some(canon) => format!("### {canon}"),
            None => c[0].to_string(),
        });
        if normalized != original {
            write(&path, normalized.as_bytes())?;
            changed.push(f);
        }
    }
    Ok(changed)
}

/// Rebuild CHANGELOG.md: the header, the newest releases in full, then links.
pub fn rebuild() -> Result<usize> {
    let mut releases: Vec<(Version, String)> = vec![];
    if let Ok(rd) = fs::read_dir(RELEASES_DIR) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(v) = name.strip_suffix(".md") else { continue };
            let parsed = Version::parse(v)?;
            releases.push((parsed, v.to_string()));
        }
    }
    releases.sort_by_key(|r| std::cmp::Reverse(r.0.sort_key()));
    let bodies: Vec<String> = releases
        .iter()
        .take(INLINE_RELEASES)
        .map(|(_, v)| read(Path::new(RELEASES_DIR).join(format!("{v}.md"))).map(|s| s.trim_end().to_string()))
        .collect::<Result<_>>()?;
    let mut content = format!("{HEADER}\n{}\n", bodies.join("\n\n"));
    let archived: Vec<&String> = releases.iter().skip(INLINE_RELEASES).map(|(_, v)| v).collect();
    if !archived.is_empty() {
        let links: Vec<String> = archived
            .iter()
            .map(|v| format!("- [{v}](changes/releases/{v}.md)"))
            .collect();
        content.push_str(&format!(
            "\n## Earlier releases\n\nThe {} releases before this point are kept in full under \
             [`changes/releases/`](changes/releases/), one file each.\n\n{}\n",
            archived.len(),
            links.join("\n")
        ));
    }
    write(CHANGELOG_PATH, content)?;
    Ok(releases.len())
}

pub struct Compiled {
    pub entries: usize,
    pub consumed: Vec<String>,
    pub counts: Vec<(&'static str, usize)>,
}

/// Move every unreleased fragment into changes/releases/<version>.md (grouped
/// by category) and rebuild CHANGELOG.md.
pub fn compile(version: &str, date: &str) -> Result<Compiled> {
    // Release files are named after the version, so anything else (a typo,
    // `--help`) would consume every unreleased fragment into a bogus release.
    if !Regex::new(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$")
        .unwrap()
        .is_match(version)
    {
        bail!("[changelog] Not a release version: \"{version}\" (expected e.g. 0.1.1 or 0.2.0-rc.1)");
    }
    if !Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap().is_match(date) {
        bail!("[changelog] Not a date: \"{date}\" (expected YYYY-MM-DD)");
    }
    let v = validate_unreleased()?;
    if v.files.is_empty() {
        return Ok(Compiled {
            entries: 0,
            consumed: vec![],
            counts: vec![],
        });
    }
    let mut cats: Vec<(&'static str, Vec<String>)> = vec![];
    for f in &v.files {
        let content = read(Path::new(UNRELEASED_DIR).join(f))?;
        for s in parse_fragment(f, content.trim()).1 {
            match cats.iter_mut().find(|(c, _)| *c == s.category) {
                Some((_, b)) => b.push(s.body),
                None => cats.push((s.category, vec![s.body])),
            }
        }
    }
    cats.sort_by_key(|(c, _)| category_rank(c));
    let mut lines = vec![format!("## [{version}] — {date}"), String::new()];
    for (cat, entries) in &cats {
        lines.push(format!("### {cat}"));
        lines.push(String::new());
        for e in entries {
            lines.push(e.clone());
            lines.push(String::new());
        }
    }
    fs::create_dir_all(RELEASES_DIR)?;
    write(
        Path::new(RELEASES_DIR).join(format!("{version}.md")),
        format!("{}\n", lines.join("\n").trim_end()),
    )?;
    for f in &v.files {
        fs::remove_file(Path::new(UNRELEASED_DIR).join(f))?;
    }
    rebuild()?;
    Ok(Compiled {
        entries: v.entries,
        consumed: v.files,
        counts: v.counts,
    })
}

// ── Release candidates' notes → a stable release's fragment ────────────────

/// Merge RC notes: categories in first-seen order, bullets verbatim (with
/// continuation lines), repeats dropped.
pub fn merge_rc_notes(files: &[String]) -> String {
    type Cats = Vec<(String, Vec<String>)>;
    type Seen = BTreeMap<String, HashSet<String>>;
    fn flush(category: &Option<String>, bullet: &mut Option<Vec<String>>, cats: &mut Cats, seen: &mut Seen) {
        let (Some(c), Some(b)) = (category, bullet.take()) else {
            return;
        };
        let body = b.join("\n").trim_end().to_string();
        if seen.get_mut(c).is_some_and(|known| known.insert(body.clone())) {
            if let Some((_, list)) = cats.iter_mut().find(|(n, _)| n == c) {
                list.push(body);
            }
        }
    }

    let heading = Regex::new(r"^### (.+?)\s*$").unwrap();
    let mut categories: Cats = vec![];
    let mut seen: Seen = BTreeMap::new();
    for text in files {
        let mut category: Option<String> = None;
        let mut bullet: Option<Vec<String>> = None;
        for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
            if line.starts_with("## ") {
                continue;
            }
            if let Some(h) = heading.captures(line) {
                flush(&category, &mut bullet, &mut categories, &mut seen);
                let name = h[1].to_string();
                if !categories.iter().any(|(n, _)| *n == name) {
                    categories.push((name.clone(), vec![]));
                    seen.insert(name.clone(), HashSet::new());
                }
                category = Some(name);
                continue;
            }
            if category.is_none() {
                continue;
            }
            if line.starts_with("- ") {
                flush(&category, &mut bullet, &mut categories, &mut seen);
                bullet = Some(vec![line.to_string()]);
            } else if !line.trim().is_empty() {
                if let Some(b) = bullet.as_mut() {
                    b.push(line.to_string());
                }
            } else {
                flush(&category, &mut bullet, &mut categories, &mut seen);
            }
        }
        flush(&category, &mut bullet, &mut categories, &mut seen);
    }
    let sections: Vec<String> = categories
        .into_iter()
        .filter(|(_, b)| !b.is_empty())
        .map(|(c, b)| format!("### {c}\n\n{}", b.join("\n")))
        .collect();
    if sections.is_empty() {
        String::new()
    } else {
        format!("{}\n", sections.join("\n\n"))
    }
}

/// The merged fragment for `base` (e.g. "0.1.2") from its RC files, oldest
/// candidate first; "" when no RC left notes.
pub fn stable_fragment_from_rc_notes(base: &str) -> Result<String> {
    let rx = Regex::new(&format!(r"^{}-rc\.(\d+)\.md$", regex::escape(base))).unwrap();
    let mut found: Vec<(u64, String)> = vec![];
    if let Ok(rd) = fs::read_dir(RELEASES_DIR) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(c) = rx.captures(&name) {
                found.push((c[1].parse().unwrap_or(0), name));
            }
        }
    }
    found.sort();
    let texts: Vec<String> = found
        .iter()
        .map(|(_, n)| read(Path::new(RELEASES_DIR).join(n)))
        .collect::<Result<_>>()?;
    Ok(merge_rc_notes(&texts))
}

// ── CLI ──────────────────────────────────────────────────────────────────────

/// `changes check [--staged] [--base R] [--head R] [--require-on-code-changes] [--quiet] [--fix]`
pub fn cmd_check(mut args: Vec<String>) -> Result<()> {
    let staged = util::take_flag(&mut args, "--staged");
    let base = util::take_opt(&mut args, "--base");
    let head = util::take_opt(&mut args, "--head").unwrap_or_else(|| "HEAD".into());
    let require = util::take_flag(&mut args, "--require-on-code-changes");
    let quiet = util::take_flag(&mut args, "--quiet");
    let fix = util::take_flag(&mut args, "--fix");
    if util::take_flag(&mut args, "--help") || util::take_flag(&mut args, "-h") {
        println!("Usage: cargo xtask changes check [--staged] [--base <ref>] [--head <ref>] [--require-on-code-changes] [--fix]");
        return Ok(());
    }
    if let Some(a) = args.first() {
        bail!("Unknown flag: {a}");
    }

    let changed: Vec<String> = if staged {
        util::git(&["diff", "--cached", "--name-only", "--diff-filter=ACMR"])
    } else if let Some(b) = &base {
        util::git(&["diff", "--name-only", &format!("{b}...{head}")])
    } else {
        util::git(&["diff", "--name-only"])
    }
    .lines()
    .map(str::trim)
    .filter(|l| !l.is_empty())
    .map(String::from)
    .collect();

    let doc_only =
        Regex::new(r"^(README\.md|CHANGELOG\.md|CONTRIBUTING\.md|AGENTS\.md|TODO\.md|changes/|docs/|\.github/)")
            .unwrap();
    let non_doc = changed.iter().filter(|f| !doc_only.is_match(f)).count();
    let fragments = changed
        .iter()
        .filter(|f| f.starts_with("changes/unreleased/") && f.ends_with(".md"))
        .count();
    if require && non_doc > 0 && fragments == 0 {
        bail!("Missing changelog fragment: code changes detected but no changes/unreleased/*.md file changed.");
    }
    if !Path::new(UNRELEASED_DIR).exists() {
        if !quiet {
            println!("[changelog] changes/unreleased does not exist — skipping format validation.");
        }
        return Ok(());
    }
    if fix {
        let fixed = normalize_category_casing()?;
        if !quiet && !fixed.is_empty() {
            println!("[changelog] Normalized category casing in: {}", fixed.join(", "));
        }
    }
    let v = validate_unreleased()?;
    if !quiet {
        if v.files.is_empty() {
            println!("[changelog] No unreleased fragments present.");
        } else {
            println!(
                "[changelog] OK: {} entries across {} fragment(s).",
                v.entries,
                v.files.len()
            );
        }
    }
    Ok(())
}

/// `changes new <name…> [--category C]`: scaffold a fragment, print its path.
pub fn cmd_new(mut args: Vec<String>) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Usage: scripts/cli.sh changes new <name> [--category <Category>]");
        println!("Categories: {}", CATEGORY_ORDER.join(", "));
        return Ok(());
    }
    let category = util::take_opt(&mut args, "--category")
        .or_else(|| util::take_opt(&mut args, "-c"))
        .unwrap_or_else(|| "Docs".into());
    if let Some(f) = args.iter().find(|a| a.starts_with('-')) {
        bail!("Unknown flag: {f}");
    }
    let name = args.join("-");
    if name.is_empty() {
        bail!("Missing fragment name. Example: scripts/cli.sh changes new fix-login-bug --category Bugfixes");
    }
    let Some(category) = canonical_category(&category) else {
        bail!("Invalid category `{category}`. Allowed: {}", CATEGORY_ORDER.join(", "));
    };
    let slug: String = {
        let lower = name.to_lowercase();
        let s = Regex::new("[^a-z0-9]+")
            .unwrap()
            .replace_all(lower.trim(), "-")
            .into_owned();
        s.trim_matches('-').chars().take(80).collect()
    };
    let title: String = slug
        .split('-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    fs::create_dir_all(UNRELEASED_DIR)?;
    let mut attempt = slug.clone();
    let mut n = 1;
    while Path::new(UNRELEASED_DIR).join(format!("{attempt}.md")).exists() {
        n += 1;
        attempt = format!("{slug}-{n}");
    }
    let path = Path::new(UNRELEASED_DIR).join(format!("{attempt}.md"));
    let title = if title.is_empty() {
        "Short title".to_string()
    } else {
        title
    };
    write(
        &path,
        format!("### {category}\n\n- **{title}**: describe what changed and why.\n"),
    )?;
    println!("{}", path.display());
    Ok(())
}

/// `changes compile <version> [date]` / `changes rebuild`.
pub fn cmd_compile(args: Vec<String>) -> Result<()> {
    let Some(version) = args.first().filter(|a| !a.starts_with('-')) else {
        println!(
            "Usage: cargo xtask changes compile <version> [YYYY-MM-DD]\n         \
             Move all unreleased fragments into changes/releases/<version>.md"
        );
        return Err(util::exit(if args.is_empty() { 1 } else { 0 }));
    };
    let date = args.get(1).cloned().unwrap_or_else(util::today_utc);
    let r = compile(version, &date)?;
    if r.entries == 0 {
        println!("[changelog] No unreleased fragments to compile.");
    } else {
        println!(
            "[changelog] Compiled {} entries from {} fragment(s): {}",
            r.entries,
            r.consumed.len(),
            r.consumed.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments() {
        let (e, s, n) = parse_fragment(
            "a.md",
            "### bugfixes\n\n- **x**: y\n  more\n\n### Build\n\n- one\n- two\n",
        );
        assert!(e.is_empty(), "{e:?}");
        assert_eq!(n, 3);
        assert_eq!(s[0].category, "Bugfixes");
        assert_eq!(s[0].body, "- **x**: y\n  more");
        let (e, _, _) = parse_fragment("b.md", "intro\n### Features\n\n- x\n");
        assert!(e[0].contains("unknown category `intro`"), "{e:?}");
        let (e, _, _) = parse_fragment("c.md", "### Features\n\nno bullet\n");
        assert!(e[0].contains("must contain at least one"), "{e:?}");
        let (e, _, _) = parse_fragment("d.md", "### Nope\n\n- x\n");
        assert!(e[0].contains("unknown category `Nope`"), "{e:?}");
    }

    #[test]
    fn rc_merge() {
        let a = "## [0.1.2-rc.1] — d\n\n### Features\n\n- **a**: x\n  cont\n- **b**: y\n".to_string();
        let b = "## [0.1.2-rc.2] — d\n\n### Bugfixes\n\n- **c**: z\n\n### Features\n\n- **b**: y\n".to_string();
        assert_eq!(
            merge_rc_notes(&[a, b]),
            "### Features\n\n- **a**: x\n  cont\n- **b**: y\n\n### Bugfixes\n\n- **c**: z\n"
        );
        assert_eq!(merge_rc_notes(&[]), "");
    }
}
