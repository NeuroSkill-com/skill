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

/// The rest of `typed` from a known question (`corpus`, best first): one that
/// starts with it, else one holding its last words (two or three, or one and
/// most of the word being typed), continued from there. `None` when nothing
/// fits.
pub fn complete(typed: &str, corpus: &[String]) -> Option<String> {
    let low: String = typed.to_lowercase();
    let n = typed.chars().count();

    // A known question that starts with what is typed.
    for q in corpus {
        let head: String = q.chars().take(n).collect();
        if q.chars().count() > n && head.to_lowercase() == low {
            let rest: String = q.chars().skip(n).collect();
            if rest.chars().any(char::is_alphanumeric) {
                return Some(rest);
            }
        }
    }

    // Its last words inside one: continue as it does.
    let words: Vec<&str> = typed.split_whitespace().collect();
    let (context, partial) = if typed.ends_with(char::is_whitespace) {
        (&words[..], "")
    } else {
        words.split_last().map(|(last, rest)| (rest, *last))?
    };
    let norm = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let partial_low = partial.to_lowercase();
    for k in (1..=context.len().min(3)).rev() {
        if k == 1 && partial.chars().count() < 3 {
            break;
        }
        let ctx: Vec<String> = context[context.len() - k..].iter().map(|w| norm(w)).collect();
        for q in corpus {
            let qw: Vec<&str> = q.split_whitespace().collect();
            for i in 0..qw.len().saturating_sub(k) {
                let next = qw[i + k];
                if (0..k).all(|j| norm(qw[i + j]) == ctx[j])
                    && next.to_lowercase().starts_with(&partial_low)
                    && (next.chars().count() > partial.chars().count() || i + k + 1 < qw.len())
                {
                    let mut rest: String = next.chars().skip(partial.chars().count()).collect();
                    for w in &qw[i + k + 1..] {
                        rest.push(' ');
                        rest.push_str(w);
                    }
                    let rest = if partial.is_empty() && !typed.ends_with(' ') {
                        format!(" {rest}")
                    } else {
                        rest
                    };
                    if rest.chars().any(char::is_alphanumeric) {
                        return Some(rest);
                    }
                }
            }
        }
    }
    None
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
        assert_eq!(complete("How foc", &corpus()).as_deref(), Some("used am I right now?"));
        assert_eq!(complete("should I take a", &corpus()).as_deref(), Some(" break now?"));
        assert_eq!(
            complete("What did", &corpus()).as_deref(),
            Some(" I eat before my best focus?")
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
