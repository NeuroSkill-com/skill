//! The Ask box's local model: the user's past questions and a bank of good
//! ones. A question starting with what is typed gives its rest; else the last
//! words typed, found inside a known question, continue as it does.

/// Good questions to offer before the user has asked many of their own.
pub const BANK: &[&str] = &[
    "How focused am I right now?",
    "How focused was I this morning?",
    "How focused was I today?",
    "How focused was I this week?",
    "How calm am I right now?",
    "How calm was I during my last meditation?",
    "How was my last meditation?",
    "How did I sleep last night?",
    "How well did I sleep this week?",
    "How tired am I right now?",
    "Why am I so tired today?",
    "Why am I distracted?",
    "Why can't I focus?",
    "Am I tired?",
    "Am I stressed?",
    "Am I in a flow state?",
    "Am I ready for deep work?",
    "When do I focus best during the day?",
    "When should I take a break?",
    "When was I most focused this week?",
    "When am I most productive?",
    "What is my mood right now?",
    "What was my calm level today?",
    "What does my brain state say right now?",
    "What should I work on next?",
    "What time of day am I most focused?",
    "What helps me focus?",
    "What breaks my focus?",
    "Should I take a break now?",
    "Should I meditate now?",
    "Should I start a hard task now?",
    "Compare my focus today with yesterday.",
    "Compare this week with last week.",
    "Show my focus over the last hour.",
    "Show my brain state for today.",
    "Summarize my day.",
    "Summarize my week.",
    "Give me a breathing exercise.",
    "Help me get back into focus.",
    "Help me wind down for sleep.",
    "Which files did I focus on most?",
    "Which apps distract me the most?",
    "How long did I work without a break?",
    "How much deep work did I do today?",
    "Is my signal quality good?",
    "Is my headset fitted well?",
    "Did coffee change my focus?",
    "Did I sleep enough?",
];

/// The rest of `typed` from the known questions (all weighing the same;
/// see [`complete_weighted`]).
pub fn complete(typed: &str, corpus: &[String]) -> Option<String> {
    let items: Vec<(&str, u32)> = corpus.iter().map(|q| (q.as_str(), 1)).collect();
    complete_weighted(typed, &items)
}

/// The rest of `typed`, from questions and how much each counts (the user's
/// own more than a bank's): from those that start with it, else from those
/// holding its last words (two or three, or one and most of the word being
/// typed), continued from there.
///
/// As a shell's Tab: one way on is offered; so is one that clearly leads
/// (twice the weight of the next); else only what they all go on with, to a
/// word's end — or nothing. Offering the first of many was wrong five times
/// in six on held-out questions (`examples/question_eval.rs`).
pub fn complete_weighted(typed: &str, items: &[(&str, u32)]) -> Option<String> {
    QuestionIndex::new(items.iter().map(|(q, w)| (q.to_string(), *w))).complete(typed)
}

/// One known question, read once: its text lowercased and its words.
struct Entry {
    text: String,
    lower: String,
    chars: usize,
    words: Vec<String>,
    /// Its words lowercased, without their punctuation.
    norm: Vec<String>,
    weight: u32,
}

fn norm(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// The known questions, read once (lowercased, split into words) so each
/// keystroke only compares: what [`complete_weighted`] does, without redoing
/// that work over the whole corpus every time.
pub struct QuestionIndex {
    entries: Vec<Entry>,
}

impl QuestionIndex {
    pub fn new(items: impl IntoIterator<Item = (String, u32)>) -> Self {
        Self {
            entries: items
                .into_iter()
                .map(|(text, weight)| {
                    let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
                    Entry {
                        lower: text.to_lowercase(),
                        chars: text.chars().count(),
                        norm: words.iter().map(|w| norm(w)).collect(),
                        words,
                        text,
                        weight,
                    }
                })
                .collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every question and its weight (the user's own weigh most), in order.
    pub fn items(&self) -> impl Iterator<Item = (&str, u32)> {
        self.entries.iter().map(|e| (e.text.as_str(), e.weight))
    }

    /// See [`complete_weighted`].
    pub fn complete(&self, typed: &str) -> Option<String> {
        let low = typed.to_lowercase();
        let n = typed.chars().count();

        // Questions that start with what is typed.
        let mut ways: Vec<(String, u32)> = Vec::new();
        for e in &self.entries {
            if e.chars > n && e.lower.starts_with(&low) {
                let rest: String = e.text.chars().skip(n).collect();
                if rest.chars().any(char::is_alphanumeric) {
                    add_way(&mut ways, rest, e.weight);
                }
            }
        }
        if let Some(rest) = choose(&ways) {
            return Some(rest);
        }
        if !ways.is_empty() {
            return None;
        }

        // Its last words inside some: continue as they do.
        let words: Vec<&str> = typed.split_whitespace().collect();
        let (context, partial) = if typed.ends_with(char::is_whitespace) {
            (&words[..], "")
        } else {
            words.split_last().map(|(last, rest)| (rest, *last))?
        };
        let partial_low = partial.to_lowercase();
        let partial_n = partial.chars().count();
        for k in (1..=context.len().min(3)).rev() {
            if k == 1 && partial_n < 3 {
                break;
            }
            let ctx: Vec<String> = context[context.len() - k..].iter().map(|w| norm(w)).collect();
            let mut ways: Vec<(String, u32)> = Vec::new();
            for e in &self.entries {
                for i in 0..e.words.len().saturating_sub(k) {
                    if e.norm[i..i + k] != ctx[..] {
                        continue;
                    }
                    let next = &e.words[i + k];
                    if !next.to_lowercase().starts_with(&partial_low)
                        || (next.chars().count() <= partial_n && i + k + 1 >= e.words.len())
                    {
                        continue;
                    }
                    let mut rest: String = next.chars().skip(partial_n).collect();
                    for w in &e.words[i + k + 1..] {
                        rest.push(' ');
                        rest.push_str(w);
                    }
                    let rest = if partial.is_empty() && !typed.ends_with(' ') {
                        format!(" {rest}")
                    } else {
                        rest
                    };
                    if rest.chars().any(char::is_alphanumeric) {
                        add_way(&mut ways, rest, e.weight);
                    }
                    break;
                }
            }
            if let Some(rest) = choose(&ways) {
                return Some(rest);
            }
            if !ways.is_empty() {
                return None;
            }
        }
        None
    }
}

fn add_way(ways: &mut Vec<(String, u32)>, rest: String, w: u32) {
    match ways.iter_mut().find(|(r, _)| r.eq_ignore_ascii_case(&rest)) {
        Some((_, total)) => *total += w,
        None => ways.push((rest, w)),
    }
}

/// One way on, or one that clearly leads, or what all of them share (to a
/// word's end, at least a word); else none.
fn choose(ways: &[(String, u32)]) -> Option<String> {
    match ways {
        [] => None,
        [(only, _)] => Some(only.clone()),
        _ => {
            let mut by: Vec<&(String, u32)> = ways.iter().collect();
            by.sort_by_key(|w| std::cmp::Reverse(w.1));
            if by[0].1 >= 2 && by[0].1 >= 2 * by[1].1 {
                return Some(by[0].0.clone());
            }
            // What they all share, cut back to a word's end.
            let first: Vec<char> = by[0].0.chars().collect();
            let mut len = first.len();
            for (w, _) in &by[1..] {
                let common = first
                    .iter()
                    .zip(w.chars())
                    .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                    .count();
                len = len.min(common);
            }
            let shared: String = first[..len].iter().collect();
            let next_is_break = first.get(len).is_none_or(|c| !c.is_alphanumeric());
            let shared = if next_is_break {
                shared
            } else {
                shared
                    .rfind(|c: char| !c.is_alphanumeric())
                    .map_or(String::new(), |i| shared[..i].to_string())
            };
            let shared = shared.trim_end().to_string();
            (shared.chars().filter(|c| c.is_alphanumeric()).count() >= 2).then_some(shared)
        }
    }
}

/// Every word of `typed + rest` (the word being finished, and those after
/// it) is one the questions in `corpus` use, case aside — a check on a tiny
/// model's text, which can invent words ("…this mosul?").
pub fn words_known(typed: &str, rest: &str, corpus: &[String]) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '\'')
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let known: std::collections::HashSet<String> = corpus.iter().flat_map(|q| words(q)).collect();
    // From the word being typed (if `rest` finishes it) to the end.
    let joined = format!("{typed}{rest}");
    let start = if rest.starts_with(|c: char| c.is_alphanumeric()) {
        typed
            .rfind(|c: char| !c.is_alphanumeric() && c != '\'')
            .map_or(0, |i| i + 1)
    } else {
        typed.len()
    };
    let new = words(&joined[start..]);
    !new.is_empty() && new.iter().all(|w| known.contains(w))
}

/// The rest of the question, to append to `typed`, from a model's whole
/// question: kept only if it starts with what was typed (any case), cut after
/// its first question mark, as plain text. Empty when it does not fit.
pub fn rest_of(typed: &str, full: &str) -> String {
    // Plain text: a chat model's markdown (`**…**`, `` `…` ``) is not for a text box.
    let plain = full
        .lines()
        .next()
        .unwrap_or("")
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let full = plain.trim().trim_matches(['"', '\u{201c}', '\u{201d}']).trim_start();
    // Compared by characters, case-insensitively; cut by the same count.
    let n = typed.chars().count();
    let head: String = full.chars().take(n).collect();
    if head.to_lowercase() != typed.to_lowercase() {
        return String::new();
    }
    let rest: String = full.chars().skip(n).collect();
    let rest = match rest.find('?') {
        Some(q) => &rest[..=q],
        None => rest.as_str(),
    };
    if rest.chars().any(char::is_alphanumeric) {
        rest.trim_end().to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus() -> Vec<String> {
        let mut c = vec!["What did I eat before my best focus?".to_string()];
        c.extend(BANK.iter().map(|q| q.to_string()));
        c
    }

    #[test]
    fn a_known_question_starting_as_typed_gives_its_rest() {
        // "How focused am I right now?", "…was I this morning?", …: what they share.
        assert_eq!(complete("How foc", &corpus()).as_deref(), Some("used"));
        assert_eq!(complete("should I take a", &corpus()).as_deref(), Some(" break now?"));
        assert_eq!(
            complete("What did", &corpus()).as_deref(),
            Some(" I eat before my best focus?")
        );
    }

    #[test]
    fn many_ways_on_offer_only_what_they_share_or_the_one_that_leads() {
        let c: Vec<String> = [
            "How tired was I this morning?",
            "How tired was I yesterday?",
            "What was my alpha power today?",
            "What was my alpha power yesterday?",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(complete("How tired was I ", &c), None, "no word in common");
        assert_eq!(complete("What was my al", &c).as_deref(), Some("pha power"));
        // The user's own question counts more than the bank's.
        let w = [
            ("How tired was I after lunch?", 4),
            ("How tired was I this morning?", 1),
            ("How tired was I yesterday?", 1),
        ];
        assert_eq!(
            complete_weighted("How tired was I ", &w).as_deref(),
            Some("after lunch?")
        );
    }

    #[test]
    fn the_last_words_continue_as_a_known_question_does() {
        assert_eq!(
            complete("How focused was I during my last", &corpus()).as_deref(),
            Some(" meditation?")
        );
        assert_eq!(
            complete("Tell me how well did I sl", &corpus()).as_deref(),
            Some("eep this week?")
        );
        assert_eq!(
            complete("and then the files did I ", &corpus()).as_deref(),
            Some("focus on most?")
        );
    }

    #[test]
    fn nothing_local_fits_unrelated_text() {
        assert_eq!(complete("Translate this sentence", &corpus()), None);
        assert_eq!(complete("x", &corpus()), None);
        assert_eq!(complete("zebra my", &corpus()), None);
    }

    #[test]
    fn a_tiny_model_s_words_must_be_known() {
        let c = corpus();
        assert!(words_known("How focu", "sed was I this morning?", &c));
        assert!(words_known("Should I ", "take a break now?", &c));
        assert!(!words_known("Should I", " be more focused on my brain this mosul?", &c));
        assert!(
            !words_known("How foc", "zzz?", &c),
            "the finished word must be known too"
        );
    }

    #[test]
    fn a_model_question_gives_the_rest_only_if_it_starts_as_typed() {
        assert_eq!(rest_of("How focused", "How focused was I today?"), " was I today?");
        assert_eq!(rest_of("Am I tir", "Am I tired today?"), "ed today?");
        assert_eq!(rest_of("how foc", "How focused am I? And why"), "used am I?");
        assert_eq!(rest_of("How focused", "\"How focused was I?\""), " was I?");
        assert_eq!(rest_of("Why am I ", "Why am I tired?"), "tired?");
        assert_eq!(rest_of("Ça va", "Ça va bien ?"), " bien ?");
        assert_eq!(rest_of("What was my calm", "I am calm today."), "");
        assert_eq!(rest_of("How focused", "How focused?"), "");
        assert_eq!(rest_of("What is", "What is **alpha** `power`?"), " alpha power?");
    }
}
