//! Deterministic transcript post-processing (spec *Patterns → Post-processing
//! algorithm*). The steps, in order:
//!
//! 1. [`strip_artifacts`]: whisper tokens such as `[BLANK_AUDIO]`, `(silence)`
//!    and C0 control characters other than `\n`/`\t`.
//! 2. [`normalize_whitespace`]: collapse spaces/tabs, drop spaces before
//!    `, . ! ? ; :`, trim.
//! 3. Filler removal (only when [`PostProcessOptions::remove_fillers`]), then
//!    step 2 again and removal of any leading `,`.
//! 4. Capitalization fix-up where a removed filler started a sentence.
//! 5. Dictionary replacements ([`crate::dictionary`]).
//!
//! Steps 3 and 4 are implemented together by [`remove_fillers`].
//!
//! Regex semantics: the `regex` crate with `(?i)` and `\b`, both Unicode-aware,
//! so `"Muséum"` and `"créer"` keep their `um`/`er`.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::dictionary::{apply_replacements, Replacement};

/// Filler words shared with the Kotlin and TS ports.
static FILLER_WORDS: LazyLock<Vec<String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../shared/filler-words.json"))
        .expect("shared/filler-words.json must be a JSON array of strings")
});

/// Bracketed or parenthesized tokens made only of letters, spaces and
/// underscores. Digits (e.g. `(2)`, `[3]`) are not artifacts.
static ARTIFACT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[\p{L}_ ]+\]|\([\p{L}_ ]+\)").expect("static regex"));

/// C0 control characters except `\t` (0x09) and `\n` (0x0A).
static CONTROL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0B-\x1F]").expect("static regex"));

static SPACES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+").expect("static regex"));

static SPACE_BEFORE_PUNCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" +([,.!?;:])").expect("static regex"));

/// A filler as a whole word, with directly adjacent commas on both sides and
/// the spaces/tabs around them. Sentence punctuation after it is not consumed.
static FILLER_RE: LazyLock<Regex> = LazyLock::new(|| {
    let mut words: Vec<&str> = FILLER_WORDS.iter().map(String::as_str).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    let alternation = words
        .iter()
        .map(|w| regex::escape(w))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!(
        r"(?i)[ \t]*(?:,[ \t]*)?\b(?:{alternation})\b(?:[ \t]*,)?[ \t]*"
    ))
    .expect("filler regex")
});

/// Marks a letter that must be upper-cased. Safe as a sentinel because
/// [`strip_artifacts`] has already removed every C0 character but `\t`/`\n`.
const CAPITALIZE_MARK: char = '\u{1}';

/// Options for [`postprocess`]. Field names match the conformance vectors and
/// the settings schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PostProcessOptions {
    /// Steps 3 and 4. `true` in `rules`/`llm` cleanup modes, `false` in `raw`.
    pub remove_fillers: bool,
    /// Step 5.
    pub replacements: Vec<Replacement>,
}

/// The filler words loaded from `shared/filler-words.json`.
pub fn filler_words() -> &'static [String] {
    &FILLER_WORDS
}

/// Runs all five steps on a raw transcript.
pub fn postprocess(text: &str, options: &PostProcessOptions) -> String {
    let mut out = normalize_whitespace(&strip_artifacts(text));
    if options.remove_fillers {
        out = remove_fillers(&out);
    }
    if !options.replacements.is_empty() {
        out = apply_replacements(&out, &options.replacements);
    }
    out
}

/// Step 1. Artifacts become a space (so neighbouring words don't merge);
/// control characters are removed outright.
pub fn strip_artifacts(text: &str) -> String {
    let without_controls = CONTROL_RE.replace_all(text, "");
    ARTIFACT_RE.replace_all(&without_controls, " ").into_owned()
}

/// Step 2. Newlines are kept; Unicode whitespace at either end is trimmed.
pub fn normalize_whitespace(text: &str) -> String {
    let collapsed = SPACES_RE.replace_all(text, " ");
    SPACE_BEFORE_PUNCT_RE
        .replace_all(&collapsed, "$1")
        .trim()
        .to_owned()
}

/// Steps 3 and 4 on step-2 output: removes fillers, re-normalizes, strips a
/// leading `,`, then upper-cases the first letter after each removed filler
/// that started the text or followed `.`, `!` or `?`. No other character's
/// case is touched.
pub fn remove_fillers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut pending_capital = false;
    let mut removed_any = false;

    for m in FILLER_RE.find_iter(text) {
        push_segment(&mut out, &text[last..m.start()], &mut pending_capital);
        let before =
            out.trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == CAPITALIZE_MARK);
        if before.is_empty() || before.ends_with(['.', '!', '?']) {
            pending_capital = true;
        }
        // Separate the neighbours unless a space/newline already does.
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        last = m.end();
        removed_any = true;
    }
    if !removed_any {
        return text.to_owned();
    }
    push_segment(&mut out, &text[last..], &mut pending_capital);

    let normalized = normalize_whitespace(&out);
    let normalized = normalized.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    apply_capitalize_marks(normalized)
}

/// Appends `segment`, putting [`CAPITALIZE_MARK`] before its first char if a
/// capital is pending and that char is a letter. An empty segment (two
/// adjacent fillers) keeps the capital pending for the next one.
fn push_segment(out: &mut String, segment: &str, pending_capital: &mut bool) {
    if let Some(first) = segment.chars().next() {
        if *pending_capital && first.is_alphabetic() {
            out.push(CAPITALIZE_MARK);
        }
        *pending_capital = false;
        out.push_str(segment);
    }
}

fn apply_capitalize_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == CAPITALIZE_MARK {
            if let Some(next) = chars.next() {
                out.extend(next.to_uppercase());
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_mode(text: &str) -> String {
        postprocess(
            text,
            &PostProcessOptions {
                remove_fillers: true,
                replacements: Vec::new(),
            },
        )
    }

    #[test]
    fn filler_list_is_loaded() {
        assert!(filler_words().iter().any(|w| w == "um"));
        assert!(filler_words().iter().all(|w| !w.is_empty()));
    }

    #[test]
    fn worked_example() {
        assert_eq!(
            rules_mode("um so I think, uh, we should go"),
            "So I think we should go"
        );
    }

    #[test]
    fn no_filler_returns_text_unchanged() {
        assert_eq!(remove_fillers("hello world."), "hello world.");
    }

    #[test]
    fn mark_before_punctuation_is_not_inserted() {
        assert_eq!(rules_mode("Hi. um. ok"), "Hi.. ok");
    }

    #[test]
    fn capital_skips_leading_digit() {
        assert_eq!(rules_mode("um 3 apples"), "3 apples");
    }

    #[test]
    fn newline_is_preserved_around_fillers() {
        assert_eq!(rules_mode("line one.\num line two"), "line one.\nLine two");
    }

    #[test]
    fn artifact_between_words_does_not_merge_them() {
        assert_eq!(rules_mode("hello[Music]there"), "hello there");
    }

    #[test]
    fn upper_case_expansion_is_allowed() {
        assert_eq!(rules_mode("um ßtraße"), "SStraße");
    }

    #[test]
    fn options_deserialize_from_vector_shape() {
        let o: PostProcessOptions = serde_json::from_str(
            r#"{"removeFillers":true,"replacements":[{"from":"a","to":"b"}]}"#,
        )
        .unwrap();
        assert!(o.remove_fillers);
        assert_eq!(o.replacements, vec![Replacement::new("a", "b")]);
    }
}
