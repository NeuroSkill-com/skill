//! Code completion from the workspace's own code: n-grams over its tokens,
//! one model per language, built in a moment from the files on disk and kept
//! up to date as files are saved.
//!
//! Tokens keep their leading space (`" foo"`, `"("`), so text comes back as
//! it was written; indentation is dropped and a newline is a token. At the
//! cursor: a word being typed is finished from the identifiers seen after the
//! same context (else the most frequent ones that start so), then the line
//! goes on a token at a time while one next token clearly leads, up to the
//! end of the line.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Longest context, in tokens (5-grams): three cannot tell what follows `);`
/// on one line from another.
const ORDER: usize = 4;
/// Files bigger than this are generated or data, not code to learn from.
const MAX_FILE: u64 = 512 * 1024;
/// The most code read from one workspace.
const MAX_TOTAL: u64 = 24 * 1024 * 1024;
/// A context seen this often that is still split between what follows it is
/// ambiguous: no backing off to a shorter one.
const SEEN_ENOUGH: u32 = 2;

/// Most tokens a suggestion runs to (a line of code: `=>` alone is two).
const MAX_TOKENS: usize = 32;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".venv",
    "venv",
    "vendor",
    "__pycache__",
    ".next",
    ".cache",
    "coverage",
    "pkg",
    ".vscode-test",
    ".idea",
    "Pods",
    "DerivedData",
];

/// The language a file is in, by extension (`None`: not code we learn from).
pub fn language_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" | "pyi" => "python",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "sh" | "bash" | "zsh" => "shellscript",
        "svelte" => "svelte",
        "vue" => "vue",
        "lua" => "lua",
        "scala" => "scala",
        "dart" => "dart",
        "zig" => "zig",
        _ => return None,
    })
}

/// The editor's language ids that share a model (`typescriptreact` → `typescript`).
pub fn normalize_language(id: &str) -> &str {
    match id {
        "typescriptreact" => "typescript",
        "javascriptreact" => "javascript",
        "objective-c" => "c",
        "objective-cpp" => "cpp",
        other => other,
    }
}

/// Tokens with their leading whitespace: `"  let x = f(a);\n"` →
/// `["let", " x", " =", " f", "(", "a", ")", ";", "\n"]` (indentation and
/// a line's leading space dropped; runs of spaces become one).
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    each_token(text, |spaced, tok| {
        out.push(if spaced { format!(" {tok}") } else { tok.to_string() });
    });
    out
}

/// The tokens of `text` as (a space before it, its text — a slice of
/// `text`, nothing copied), for learning without allocating.
fn each_token(text: &str, mut f: impl FnMut(bool, &str)) {
    let mut space = false;
    let mut line_start = true;
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c == '\n' {
            f(false, "\n");
            space = false;
            line_start = true;
            continue;
        }
        if c.is_whitespace() {
            space = !line_start;
            continue;
        }
        let mut end = i + c.len_utf8();
        if is_ident_char(c) {
            while let Some(&(j, n)) = it.peek() {
                if !is_ident_char(n) {
                    break;
                }
                end = j + n.len_utf8();
                it.next();
            }
        }
        f(space, &text[i..end]);
        space = false;
        line_start = false;
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// One language's n-grams. Words are kept once; a token is a word's index
/// with a bit for the space before it, and a context is a hash of up to
/// `ORDER` tokens — so learning allocates per new word and context, not per
/// position (hotpath: the string-keyed version allocated ~90 bytes per byte
/// of code read).
#[derive(Default)]
struct Model {
    ids: HashMap<String, u32>,
    words: Vec<String>,
    /// How often each word appeared as an identifier.
    freq: Vec<u32>,
    /// Context hash → (next token, count), a handful each.
    next: HashMap<u64, Vec<(u32, u32)>>,
}

/// FNV-1a over a context's tokens (and its length).
fn ctx_hash(ids: &[u32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64 ^ ids.len() as u64;
    for &id in ids {
        h ^= u64::from(id);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl Model {
    fn word_id(&mut self, word: &str) -> u32 {
        if let Some(&id) = self.ids.get(word) {
            return id;
        }
        let id = self.words.len() as u32;
        self.ids.insert(word.to_string(), id);
        self.words.push(word.to_string());
        self.freq.push(0);
        id
    }

    fn token(&self, spaced: bool, word: &str) -> Option<u32> {
        self.ids.get(word).map(|&w| (w << 1) | u32::from(spaced))
    }

    /// A token's text, with its space.
    fn text(&self, tok: u32) -> String {
        let w = &self.words[(tok >> 1) as usize];
        if tok & 1 == 1 {
            format!(" {w}")
        } else {
            w.clone()
        }
    }

    fn bare(&self, tok: u32) -> &str {
        &self.words[(tok >> 1) as usize]
    }

    fn learn(&mut self, text: &str) {
        let mut recent: Vec<u32> = Vec::with_capacity(ORDER + 1);
        each_token(text, |spaced, word| {
            let w = self.word_id(word);
            if word.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$') {
                self.freq[w as usize] += 1;
            }
            let tok = (w << 1) | u32::from(spaced);
            for k in 1..=recent.len() {
                let next = self.next.entry(ctx_hash(&recent[recent.len() - k..])).or_default();
                match next.iter_mut().find(|(t, _)| *t == tok) {
                    Some((_, c)) => *c += 1,
                    None => next.push((tok, 1)),
                }
            }
            recent.push(tok);
            if recent.len() > ORDER {
                recent.remove(0);
            }
        });
    }

    /// What follows `context`, from the longest context that is `sure`
    /// (count, total, length), as (token, count, total, context length). A
    /// long one seen once gives way to a shorter one seen more; one seen
    /// often enough and still split is the answer — none — not a shorter
    /// one that ignores what it says.
    fn follow(
        &self,
        context: &[u32],
        fits: impl Fn(u32) -> bool,
        sure: impl Fn(u32, u32, usize) -> bool,
    ) -> Option<(u32, u32, u32, usize)> {
        for k in (1..=ORDER.min(context.len())).rev() {
            let Some(next) = self.next.get(&ctx_hash(&context[context.len() - k..])) else {
                continue;
            };
            let total: u32 = next.iter().filter(|(t, _)| fits(*t)).map(|(_, c)| c).sum();
            if let Some(&(tok, count)) = next
                .iter()
                .filter(|(t, _)| fits(*t))
                .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
                .filter(|(_, count)| sure(*count, total, k))
            {
                return Some((tok, count, total, k));
            }
            if total >= SEEN_ENOUGH {
                return None;
            }
        }
        None
    }

    /// The tail's tokens as this model's, from after the last one it does
    /// not know (an unknown token breaks the context).
    fn context_of(&self, tail: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        each_token(tail, |spaced, w| match self.token(spaced, w) {
            Some(t) => ids.push(t),
            None => ids.clear(),
        });
        ids
    }
}

/// What to insert at the cursor from `model`: the rest of the word being
/// typed, then the line while one next token clearly leads (`sure`).
fn complete_from(model: &Model, before: &str, sure: impl Fn(u32, u32, usize) -> bool) -> Option<String> {
    // The last few lines are context enough.
    let tail_start = before
        .char_indices()
        .rev()
        .filter(|(_, c)| *c == '\n')
        .nth(3)
        .map_or(0, |(i, _)| i + 1);
    let tail = &before[tail_start..];
    let typing = tail.chars().last().is_some_and(is_ident_char);
    let mut out = String::new();

    // A word being typed: finish it. It starts after the last character
    // that is not part of a name; the context is what comes before it.
    let cut = if typing {
        tail.char_indices()
            .rev()
            .take_while(|(_, c)| is_ident_char(*c))
            .last()
            .map_or(tail.len(), |(i, _)| i)
    } else {
        tail.len()
    };
    let mut context = model.context_of(&tail[..cut]);
    if typing {
        let bare = &tail[cut..];
        // A space before it, as the tokenizer counts one: not a line's indent.
        let line = tail[..cut].rsplit('\n').next().unwrap_or("");
        let spaced = line.ends_with([' ', '\t']) && !line.trim().is_empty();
        let fits = |t: u32| {
            let w = model.bare(t);
            (t & 1 == 1) == spaced
                && w.len() > bare.len()
                && w.starts_with(bare)
                && w.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
        };
        let word = match model.follow(&context, fits, &sure) {
            Some((tok, ..)) => tok,
            // Not sure from the context (or none): the word so started that
            // is as sure among those — seen often, most of them.
            _ => {
                let started: Vec<usize> = (0..model.words.len())
                    .filter(|&i| {
                        let w = &model.words[i];
                        model.freq[i] > 0 && w.len() > bare.len() && w.starts_with(bare)
                    })
                    .collect();
                let total: u32 = started.iter().map(|&i| model.freq[i]).sum();
                let &best = started.iter().max_by(|&&a, &&b| {
                    model.freq[a]
                        .cmp(&model.freq[b])
                        .then(model.words[b].cmp(&model.words[a]))
                })?;
                // (as a context of two: the bar a guess must clear)
                if !sure(model.freq[best], total, 2) {
                    return None;
                }
                ((best as u32) << 1) | u32::from(spaced)
            }
        };
        out.push_str(&model.bare(word)[bare.len()..]);
        context.push(word);
    }

    // Then the line, while the next token is clear.
    for _ in 0..MAX_TOKENS {
        let Some((tok, ..)) = model.follow(&context, |_| true, &sure) else {
            break;
        };
        if model.bare(tok) == "\n" {
            break;
        }
        // Nothing typed yet on this line: start at its first token, no space.
        if out.is_empty() && !typing && (tail.ends_with(char::is_whitespace) || tail.is_empty()) {
            out.push_str(model.bare(tok));
        } else {
            out.push_str(&model.text(tok));
        }
        context.push(tok);
    }
    (!out.trim().is_empty()).then_some(out)
}

/// A workspace's code models, one per language.
pub struct CodeIndex {
    models: HashMap<String, Model>,
    /// How many files went in.
    pub files: usize,
    pub bytes: u64,
    min_count: u32,
    min_share: f64,
}

impl Default for CodeIndex {
    fn default() -> Self {
        Self {
            models: HashMap::new(),
            files: 0,
            bytes: 0,
            min_count: 4,
            min_share: 0.8,
        }
    }
}

impl CodeIndex {
    /// Read the code under `root` (skipping dependencies, build output and
    /// big files; at most a few dozen MB).
    pub fn build(root: &Path) -> Self {
        let mut index = Self::default();
        let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.filter_map(Result::ok) {
                let path = e.path();
                let Ok(kind) = e.file_type() else { continue };
                let name = e.file_name();
                let name = name.to_string_lossy();
                if kind.is_dir() {
                    if (!name.starts_with('.') || name == ".github") && !SKIP_DIRS.contains(&name.as_ref()) {
                        stack.push(path);
                    }
                    continue;
                }
                if !kind.is_file() || index.bytes >= MAX_TOTAL {
                    continue;
                }
                let Some(lang) = language_of(&path) else { continue };
                if e.metadata().map_or(true, |m| m.len() > MAX_FILE) {
                    continue;
                }
                if let Ok(text) = std::fs::read_to_string(&path) {
                    index.bytes += text.len() as u64;
                    index.files += 1;
                    index.learn(lang, &text);
                }
            }
        }
        index
    }

    /// Learn from one file's text (a saved file, or text not on disk).
    pub fn learn(&mut self, language: &str, text: &str) {
        self.models
            .entry(normalize_language(language).to_string())
            .or_default()
            .learn(text);
    }

    /// How sure a guess must be: seen `min_count` times, `min_share` of what
    /// follows its context, after at least two tokens of context. Tuned on
    /// held-out files (`examples/code_eval.rs`): wrong suggestions cost more
    /// than missing ones. The default, 4 and 0.8, offered one at 35% of
    /// positions in this repo's held-out code, 80% of them right.
    pub fn with_confidence(mut self, min_count: u32, min_share: f64) -> Self {
        self.min_count = min_count;
        self.min_share = min_share;
        self
    }

    fn sure(&self, count: u32, total: u32, context: usize) -> bool {
        context >= 2 && count >= self.min_count && f64::from(count) >= self.min_share * f64::from(total)
    }

    pub fn knows(&self, language: &str) -> bool {
        self.models.contains_key(normalize_language(language))
    }

    /// What to insert at the cursor, from the code before it: the rest of
    /// the word being typed, then the line while one next token clearly
    /// leads. `None` when nothing is confident.
    pub fn complete(&self, language: &str, before: &str) -> Option<String> {
        let model = self.models.get(normalize_language(language))?;
        complete_from(model, before, |c, t, k| self.sure(c, t, k))
    }

    /// As [`complete`](Self::complete), the file being edited first: its own
    /// text (`file`: what is around the cursor) knows its names best, and is
    /// trusted on less (seen twice). Then the workspace.
    pub fn complete_with_file(&self, language: &str, before: &str, file: &str) -> Option<String> {
        self.complete_with(language, before, &FileModel::new(file))
    }

    /// As [`complete_with_file`](Self::complete_with_file), with the file's
    /// model already built (kept while the file has not changed: typing
    /// along one line need not learn the rest again).
    pub fn complete_with(&self, language: &str, before: &str, file: &FileModel) -> Option<String> {
        let local = &file.0;
        complete_from(local, before, |c, t, k| {
            k >= 2 && c >= FILE_MIN_COUNT && f64::from(c) >= FILE_MIN_SHARE * f64::from(t)
        })
        .or_else(|| self.complete(language, before))
    }
}

/// The file being edited, learned (see [`CodeIndex::complete_with`]).
pub struct FileModel(Model);

impl FileModel {
    pub fn new(text: &str) -> Self {
        let mut m = Model::default();
        m.learn(text);
        Self(m)
    }
}

/// How sure the file's own model must be (see `complete_with_file`).
const FILE_MIN_COUNT: u32 = 2;
const FILE_MIN_SHARE: f64 = 0.8;

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "\
fn main() {
    let config = load_config(\"app.toml\").expect(\"config\");
    let server = Server::new(config.port);
    server.run().await;
}
fn other() {
    let config = load_config(\"other.toml\").expect(\"config\");
    let server = Server::new(config.port);
    server.run().await;
}
";

    fn index() -> CodeIndex {
        // The fixture says each line twice: sure enough at two.
        let mut i = CodeIndex::default().with_confidence(2, 0.5);
        i.learn("rust", CODE);
        i
    }

    #[test]
    fn tokens_keep_their_spacing() {
        assert_eq!(
            tokenize("  let x = f(a);\n"),
            ["let", " x", " =", " f", "(", "a", ")", ";", "\n"]
        );
        let back: String = tokenize("server.run().await;").concat();
        assert_eq!(back, "server.run().await;");
    }

    #[test]
    fn a_word_is_finished_and_the_line_goes_on() {
        let i = index();
        assert_eq!(
            i.complete("rust", "    let config = load_co").as_deref(),
            Some("nfig(\"")
        );
        assert_eq!(
            i.complete("rust", "fn x() {\n    let server = Server::new(con")
                .as_deref(),
            Some("fig.port);")
        );
        assert_eq!(i.complete("rust", "    server.").as_deref(), Some("run().await;"));
    }

    #[test]
    fn a_new_line_starts_with_its_first_token() {
        let i = index();
        assert_eq!(
            i.complete("rust", "    let server = Server::new(config.port);\n    ")
                .as_deref(),
            Some("server.run().await;")
        );
    }

    #[test]
    fn text_with_wide_and_accented_letters_before_the_cursor() {
        let i = index();
        // A full-width paren and an accent in a comment before: no panic,
        // and the word is still finished.
        assert_eq!(
            i.complete("rust", "// （café）\n    let config = load_co").as_deref(),
            Some("nfig(\"")
        );
        assert_eq!(i.complete("rust", "（"), None);
    }

    #[test]
    fn the_file_s_own_names_come_first() {
        let i = index();
        let file = "let widget_total = compute_widget_total(items);\nlet x = compute_widget_total(items);\n";
        assert_eq!(
            i.complete_with_file("rust", "let y = compute_wid", file).as_deref(),
            Some("get_total(items);")
        );
        // Nothing in the file: the workspace answers.
        assert_eq!(
            i.complete_with_file("rust", "    server.", "").as_deref(),
            Some("run().await;")
        );
    }

    #[test]
    fn a_name_the_file_uses_is_finished_after_a_dot() {
        let file = "fn a(model: &Model) {\n    let mut context = model.context_of(&tail[..cut]);\n}\nfn b(model: &Model) {\n    let ids = model.context_of(tail);\n}\n";
        let before = "fn c(model: &Model) {\n    let mut context = model.cont";
        assert_eq!(
            CodeIndex::default().complete_with_file("rust", before, file).as_deref(),
            Some("ext_of(")
        );
    }

    #[test]
    fn nothing_for_unknown_languages_or_unclear_continuations() {
        let i = index();
        assert_eq!(i.complete("python", "def "), None);
        assert_eq!(i.complete("rust", "zzz"), None);
        // Two different strings follow `load_config("`: not clear enough to guess.
        assert_eq!(i.complete("rust", "    let config = load_config(\""), None);
        assert_eq!(normalize_language("typescriptreact"), "typescript");
        assert_eq!(language_of(Path::new("a/b.tsx")), Some("typescript"));
    }
}
