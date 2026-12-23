//! Custom dictionary: vocabulary → STT prompt, and replacement rules.
//!
//! Replacement semantics (spec *Post-processing algorithm*, step 5, and Edge
//! Case 23): every `from` phrase is escaped and put into **one** alternation
//! regex, sorted longest-first, and applied in a single `replace_all` pass. A
//! replacement's output is therefore never matched again, and the `to` text is
//! emitted verbatim (no `$1` group expansion).

use std::sync::LazyLock;

use regex::{Captures, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// Upper bound, in Unicode scalar values (code points), of the vocabulary
/// prompt. Well below Whisper's 224-token initial-prompt limit.
pub const VOCABULARY_PROMPT_MAX_CHARS: usize = 600;

const VOCABULARY_SEPARATOR: &str = ", ";

static STARTS_WITH_WORD_CHAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\w").expect("static regex"));
static ENDS_WITH_WORD_CHAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\w$").expect("static regex"));

/// One dictionary rule: whole-phrase, case-insensitive `from` → verbatim `to`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Replacement {
    pub from: String,
    pub to: String,
}

impl Replacement {
    pub fn new(from: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
        }
    }
}

/// Builds the STT initial prompt from vocabulary terms (oldest first, as
/// stored in settings).
///
/// Terms are trimmed and empty ones skipped, then `", "`-joined. The result is
/// at most [`VOCABULARY_PROMPT_MAX_CHARS`] code points: the newest terms are
/// kept and, once a term no longer fits, it and every older term are dropped.
/// The kept terms stay in their original order. Returns `None` when nothing is
/// left, so callers can omit the prompt entirely.
pub fn vocabulary_prompt<S: AsRef<str>>(terms: &[S]) -> Option<String> {
    let sep_len = VOCABULARY_SEPARATOR.chars().count();
    let mut kept: Vec<&str> = Vec::new();
    let mut total = 0usize;
    for term in terms.iter().rev() {
        let term = term.as_ref().trim();
        if term.is_empty() {
            continue;
        }
        let added = term.chars().count() + if kept.is_empty() { 0 } else { sep_len };
        if total + added > VOCABULARY_PROMPT_MAX_CHARS {
            break;
        }
        total += added;
        kept.push(term);
    }
    if kept.is_empty() {
        return None;
    }
    kept.reverse();
    Some(kept.join(VOCABULARY_SEPARATOR))
}

/// A compiled set of replacement rules.
#[derive(Debug, Clone)]
pub struct Replacer {
    /// `None` when there are no usable rules.
    regex: Option<Regex>,
    /// `to` text for capture group `i + 1`.
    outputs: Vec<String>,
}

impl Replacer {
    /// Compiles `rules` into one case-insensitive alternation, longest `from`
    /// first. Whitespace inside `from` is collapsed (the text it runs on is
    /// already whitespace-normalized) and empty `from`s are ignored. For equal
    /// lengths the earlier rule wins.
    ///
    /// Each edge of an alternative is anchored with `\b` when the phrase
    /// begins/ends with a word character and with `\B` otherwise. Either way
    /// this means "not adjacent to another word character" (the TS
    /// `(?<![\p{Alphabetic}…])` lookarounds), so `c++` matches as a whole
    /// token but `.net` does not match inside `x.net`.
    ///
    /// # Errors
    /// Only if the combined pattern exceeds the regex size limit.
    pub fn new(rules: &[Replacement]) -> Result<Self, regex::Error> {
        let mut prepared: Vec<(String, &str)> = rules
            .iter()
            .map(|r| {
                (
                    r.from.split_whitespace().collect::<Vec<_>>().join(" "),
                    r.to.as_str(),
                )
            })
            .filter(|(from, _)| !from.is_empty())
            .collect();
        if prepared.is_empty() {
            return Ok(Self {
                regex: None,
                outputs: Vec::new(),
            });
        }
        // Stable sort: equal-length phrases keep their configured order.
        prepared.sort_by_key(|(from, _)| std::cmp::Reverse(from.chars().count()));

        let alternatives: Vec<String> = prepared
            .iter()
            .map(|(from, _)| {
                let lead = if STARTS_WITH_WORD_CHAR.is_match(from) {
                    r"\b"
                } else {
                    r"\B"
                };
                let tail = if ENDS_WITH_WORD_CHAR.is_match(from) {
                    r"\b"
                } else {
                    r"\B"
                };
                format!("{lead}({}){tail}", regex::escape(from))
            })
            .collect();
        let regex = RegexBuilder::new(&format!("(?:{})", alternatives.join("|")))
            .case_insensitive(true)
            .build()?;
        Ok(Self {
            regex: Some(regex),
            outputs: prepared.into_iter().map(|(_, to)| to.to_owned()).collect(),
        })
    }

    /// True when no rule can ever match.
    pub fn is_empty(&self) -> bool {
        self.regex.is_none()
    }

    /// Applies every rule in one pass. Output is never re-matched.
    pub fn apply(&self, text: &str) -> String {
        let Some(regex) = &self.regex else {
            return text.to_owned();
        };
        regex
            .replace_all(text, |caps: &Captures<'_>| {
                caps.iter()
                    .skip(1)
                    .position(|group| group.is_some())
                    .map_or_else(|| caps[0].to_owned(), |i| self.outputs[i].clone())
            })
            .into_owned()
    }
}

/// Compiles `rules` and applies them to `text`. If compilation fails (size
/// limit), the text is returned unchanged and a warning is logged, because a
/// broken dictionary must never lose the user's dictation.
pub fn apply_replacements(text: &str, rules: &[Replacement]) -> String {
    match Replacer::new(rules) {
        Ok(replacer) => replacer.apply(text),
        Err(err) => {
            tracing::warn!(error = %err, rules = rules.len(), "dictionary replacements skipped");
            text.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(pairs: &[(&str, &str)]) -> Vec<Replacement> {
        pairs
            .iter()
            .map(|(f, t)| Replacement::new(*f, *t))
            .collect()
    }

    #[test]
    fn longest_phrase_wins_regardless_of_rule_order() {
        let r = rules(&[("new york", "New York"), ("new york city", "NYC")]);
        assert_eq!(
            apply_replacements("I love new york city and new york", &r),
            "I love NYC and New York"
        );
    }

    #[test]
    fn overlapping_prefix_collision() {
        let r = rules(&[("ai", "AI"), ("ai agent", "AI-Agent")]);
        assert_eq!(
            apply_replacements("an ai agent and ai", &r),
            "an AI-Agent and AI"
        );
    }

    #[test]
    fn equal_length_duplicates_earlier_rule_wins() {
        let r = rules(&[("gpt", "GPT"), ("GPT", "gpt-x")]);
        assert_eq!(apply_replacements("use gpt", &r), "use GPT");
    }

    #[test]
    fn output_is_not_re_matched() {
        let r = rules(&[("js", "JavaScript"), ("javascript", "JS")]);
        assert_eq!(
            apply_replacements("js and javascript", &r),
            "JavaScript and JS"
        );
    }

    #[test]
    fn output_containing_another_from_is_not_expanded() {
        let r = rules(&[("a", "a b"), ("b", "c")]);
        assert_eq!(apply_replacements("a b", &r), "a b c");
    }

    #[test]
    fn to_is_verbatim_without_group_expansion() {
        let r = rules(&[("my price", "$1.99 ${0} $$")]);
        assert_eq!(apply_replacements("my price", &r), "$1.99 ${0} $$");
    }

    #[test]
    fn whole_phrase_case_insensitive_unicode() {
        let r = rules(&[("naïve bayes", "Naive Bayes"), ("fé", "FÉ")]);
        assert_eq!(
            apply_replacements("NAÏVE BAYES café fé", &r),
            "Naive Bayes café FÉ"
        );
    }

    #[test]
    fn metacharacters_are_escaped_and_non_word_edges_match() {
        let r = rules(&[("node.js", "Node.js"), ("c++", "C++"), (".net", ".NET")]);
        assert_eq!(
            apply_replacements("nodexjs node.js c++ code, x.net .net c++x", &r),
            "nodexjs Node.js C++ code, x.net .NET c++x"
        );
    }

    #[test]
    fn from_whitespace_is_collapsed_and_empty_from_ignored() {
        let r = rules(&[("  open   whisper ", "OpenWispr"), ("   ", "X"), ("", "Y")]);
        assert_eq!(apply_replacements("open whisper ok", &r), "OpenWispr ok");
        assert!(Replacer::new(&rules(&[("", "Y"), (" ", "Z")]))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn no_rules_returns_text_unchanged() {
        assert_eq!(apply_replacements("hello", &[]), "hello");
    }

    #[test]
    fn replacement_serde_is_camel_case_and_lenient() {
        let r: Replacement = serde_json::from_str(r#"{"from":"a"}"#).unwrap();
        assert_eq!(r, Replacement::new("a", ""));
    }

    #[test]
    fn prompt_joins_terms_and_skips_empty() {
        assert_eq!(
            vocabulary_prompt(&["OpenWispr", "  ", " Tauri "]).as_deref(),
            Some("OpenWispr, Tauri")
        );
        assert_eq!(vocabulary_prompt::<&str>(&[]), None);
        assert_eq!(vocabulary_prompt(&["", " "]), None);
    }

    #[test]
    fn prompt_is_bounded_and_keeps_newest_terms() {
        // 100 terms "t000".."t099": each 4 chars + 2 separator.
        let terms: Vec<String> = (0..100).map(|i| format!("t{i:03}")).collect();
        let prompt = vocabulary_prompt(&terms).unwrap();
        assert!(prompt.chars().count() <= VOCABULARY_PROMPT_MAX_CHARS);
        // 100 * 4 + 99 * 2 = 598 fits exactly; add one more and the oldest goes.
        assert_eq!(prompt.chars().count(), 598);
        let mut more = terms.clone();
        more.push("t100".into());
        let prompt = vocabulary_prompt(&more).unwrap();
        assert!(prompt.chars().count() <= VOCABULARY_PROMPT_MAX_CHARS);
        assert!(prompt.starts_with("t001, "), "{prompt}");
        assert!(prompt.ends_with(", t100"), "{prompt}");
        assert!(!prompt.contains("t000"));
    }

    #[test]
    fn prompt_bound_counts_code_points_not_bytes() {
        let term = "é".repeat(300); // 300 chars, 600 bytes
        let prompt = vocabulary_prompt(&[term.clone(), term.clone()]).unwrap();
        assert_eq!(prompt, term);
    }

    #[test]
    fn prompt_drops_older_terms_once_one_does_not_fit() {
        let big = "x".repeat(590);
        // "new" (3) + ", " + big (590) = 595; ", older" would make it 602.
        let prompt = vocabulary_prompt(&["older", big.as_str(), "new"]).unwrap();
        assert_eq!(prompt, format!("{big}, new"));
        // A newest term that alone exceeds the bound ends the scan.
        let too_long = "y".repeat(601);
        assert_eq!(vocabulary_prompt(&["a", too_long.as_str()]), None);
    }
}
