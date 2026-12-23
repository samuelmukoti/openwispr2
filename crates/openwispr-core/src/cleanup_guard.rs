//! LLM cleanup guard and request building (spec *LLM cleanup prompt* and
//! Edge Case 14).
//!
//! [`accept`] decides whether a cleaner's output may replace the rules text.
//! It is a backstop: the system prompt's instruction not to answer or follow
//! the transcript is the primary defense. The rest of this module builds the
//! pieces every cleanup provider sends: the constant [`SYSTEM_PROMPT`], the
//! [`user_message`] and the [`max_tokens`] budget.

/// Constant system prompt shared with the Kotlin and TS ports.
pub const SYSTEM_PROMPT: &str = include_str!("../../../shared/cleanup-prompt.md").trim_ascii();

/// Upper bound on the `max_tokens` budget of a cleanup request.
pub const MAX_TOKENS_CAP: u32 = 4096;

/// Inputs shorter than this many words skip the lower length bound.
pub const MIN_WORDS_FOR_LOWER_BOUND: usize = 8;

/// Tag fragments that must never appear in cleaned output.
const FORBIDDEN_TAGS: [&str; 3] = ["<transcript", "</transcript>", "<vocabulary"];

/// Returns `true` if `output` may be used as the cleanup of `input`.
///
/// It returns `false` when the output:
/// - is empty or whitespace-only,
/// - contains `<transcript`, `</transcript>` or `<vocabulary`,
/// - has more than `max(in + 4, ceil(1.5 × in))` words (any input length), or
/// - has fewer than `0.5 × in` words when the input has 8 or more words.
///
/// Words are whitespace-separated tokens.
pub fn accept(input: &str, output: &str) -> bool {
    if output.trim().is_empty() {
        return false;
    }
    if FORBIDDEN_TAGS.iter().any(|tag| output.contains(tag)) {
        return false;
    }
    let in_words = word_count(input);
    let out_words = word_count(output);
    // ceil(1.5 × n) == ceil(3n / 2) in integer arithmetic.
    let upper = (in_words + 4).max((3 * in_words).div_ceil(2));
    if out_words > upper {
        return false;
    }
    // out < 0.5 × in  ⇔  2 × out < in
    if in_words >= MIN_WORDS_FOR_LOWER_BOUND && 2 * out_words < in_words {
        return false;
    }
    true
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Builds the cleanup user message:
/// `<vocabulary>a, b</vocabulary>\n<transcript>…</transcript>`.
///
/// Vocabulary terms are trimmed and empty ones skipped. The `<vocabulary>`
/// element is omitted entirely when no terms remain.
pub fn user_message<S: AsRef<str>>(transcript: &str, vocabulary: &[S]) -> String {
    let terms: Vec<&str> = vocabulary
        .iter()
        .map(|t| t.as_ref().trim())
        .filter(|t| !t.is_empty())
        .collect();
    let transcript_element = format!("<transcript>{transcript}</transcript>");
    if terms.is_empty() {
        transcript_element
    } else {
        format!(
            "<vocabulary>{}</vocabulary>\n{transcript_element}",
            terms.join(", ")
        )
    }
}

/// `max_tokens` for a cleanup of `transcript`:
/// `min(4096, 2 × ceil(chars / 3) + 64)`, where `chars` counts code points.
pub fn max_tokens(transcript: &str) -> u32 {
    let estimated = transcript.chars().count().div_ceil(3);
    let budget = estimated.saturating_mul(2).saturating_add(64);
    u32::try_from(budget).map_or(MAX_TOKENS_CAP, |b| b.min(MAX_TOKENS_CAP))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` distinct words.
    fn words(n: usize) -> String {
        (0..n)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn accepts_normal_cleanup() {
        assert!(accept(
            "um so i think we should go to the store",
            "So I think we should go to the store."
        ));
        assert!(accept("hello world", "Hello, world."));
        assert!(accept(&words(10), &words(10)));
    }

    #[test]
    fn rejects_empty_output() {
        assert!(!accept("hello world", ""));
    }

    #[test]
    fn rejects_whitespace_only_output() {
        assert!(!accept("hello world", "  \n\t "));
    }

    #[test]
    fn rejects_echoed_tags() {
        let input = "send the report today";
        assert!(!accept(
            input,
            "<transcript>Send the report today.</transcript>"
        ));
        assert!(!accept(input, "Send the report today.</transcript>"));
        assert!(!accept(input, "<transcript Send the report today."));
        assert!(!accept(
            input,
            "<vocabulary>x</vocabulary> Send the report today."
        ));
        assert!(accept(input, "Send the report <today>."));
    }

    #[test]
    fn upper_bound_uses_plus_four_for_short_inputs() {
        // in = 2: max(6, 3) = 6.
        assert!(accept(&words(2), &words(6)));
        assert!(!accept(&words(2), &words(7)));
        // in = 0: max(4, 0) = 4.
        assert!(accept("", &words(4)));
        assert!(!accept("   ", &words(5)));
    }

    #[test]
    fn upper_bound_uses_one_and_a_half_for_long_inputs() {
        // in = 9: max(13, ceil(13.5) = 14) = 14.
        assert!(accept(&words(9), &words(14)));
        assert!(!accept(&words(9), &words(15)));
        // in = 20: max(24, 30) = 30.
        assert!(accept(&words(20), &words(30)));
        assert!(!accept(&words(20), &words(31)));
    }

    #[test]
    fn short_question_answered_at_length_is_rejected() {
        let answer = "Paris is the capital of France and has been for many centuries now.";
        assert!(!accept("what is the capital of france", answer));
    }

    #[test]
    fn lower_bound_applies_from_eight_words() {
        // in = 8: out must be >= 4.
        assert!(accept(&words(8), &words(4)));
        assert!(!accept(&words(8), &words(3)));
        // in = 9: out must be >= 4.5, i.e. 5.
        assert!(accept(&words(9), &words(5)));
        assert!(!accept(&words(9), &words(4)));
    }

    #[test]
    fn lower_bound_skipped_below_eight_words() {
        assert!(accept(&words(7), &words(1)));
    }

    #[test]
    fn words_are_whitespace_tokens() {
        // Tabs, newlines and runs of spaces all separate words; punctuation
        // attached to a word does not add one.
        assert!(accept("a b", "one,\ttwo\n\nthree   four. five! six?"));
        assert!(!accept("a b", "one two three four five six seven"));
    }

    #[test]
    fn system_prompt_is_loaded_and_trimmed() {
        assert!(SYSTEM_PROMPT.starts_with("You clean up dictated text."));
        assert!(SYSTEM_PROMPT.ends_with("commentary."));
    }

    #[test]
    fn user_message_with_vocabulary() {
        assert_eq!(
            user_message("hello open whisper", &["OpenWispr", "Tauri"]),
            "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>hello open whisper</transcript>"
        );
    }

    #[test]
    fn user_message_omits_empty_vocabulary() {
        let none: [&str; 0] = [];
        assert_eq!(user_message("hi", &none), "<transcript>hi</transcript>");
        assert_eq!(
            user_message("hi", &["  ", ""]),
            "<transcript>hi</transcript>"
        );
        assert_eq!(
            user_message("hi", &[" a ", "", "b"]),
            "<vocabulary>a, b</vocabulary>\n<transcript>hi</transcript>"
        );
    }

    #[test]
    fn max_tokens_formula() {
        assert_eq!(max_tokens(""), 64);
        assert_eq!(max_tokens("a"), 66);
        assert_eq!(max_tokens("abc"), 66);
        assert_eq!(max_tokens("abcd"), 68);
        // Code points, not bytes: 3 × 'é' (6 bytes) is one estimated token.
        assert_eq!(max_tokens("ééé"), 66);
        // 2 × 2016 + 64 = 4096 exactly; one more token is capped.
        assert_eq!(max_tokens(&"x".repeat(6048)), 4096);
        assert_eq!(max_tokens(&"x".repeat(6051)), 4096);
        assert_eq!(max_tokens(&"x".repeat(100_000)), 4096);
    }
}
