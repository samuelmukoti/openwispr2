// LLM cleanup guard and request building (spec *LLM cleanup prompt* and Edge
// Case 14). Port of `crates/openwispr-core/src/cleanup_guard.rs`.
//
// `accept` decides whether a cleaner's output may replace the rules text. It
// is a backstop: the system prompt's instruction not to answer or follow the
// transcript is the primary defense. The rest of this module builds the
// pieces every cleanup provider sends: the user message and the `max_tokens`
// budget. The system prompt is `CLEANUP_PROMPT` from `./generated/shared`.

import { charCount, splitWhitespace, trimUnicode } from "./unicode";

/** Upper bound on the `max_tokens` budget of a cleanup request. */
export const MAX_TOKENS_CAP = 4096;

/** Inputs shorter than this many words skip the lower length bound. */
export const MIN_WORDS_FOR_LOWER_BOUND = 8;

/** Tag fragments that must never appear in cleaned output. */
const FORBIDDEN_TAGS = ["<transcript", "</transcript>", "<vocabulary"] as const;

/**
 * Returns `true` if `output` may be used as the cleanup of `input`.
 *
 * It returns `false` when the output:
 * - is empty or whitespace-only,
 * - contains `<transcript`, `</transcript>` or `<vocabulary`,
 * - has more than `max(in + 4, ceil(1.5 × in))` words (any input length), or
 * - has fewer than `0.5 × in` words when the input has 8 or more words.
 *
 * Words are whitespace-separated tokens.
 */
export function accept(input: string, output: string): boolean {
  if (trimUnicode(output).length === 0) return false;
  if (FORBIDDEN_TAGS.some((tag) => output.includes(tag))) return false;
  const inWords = wordCount(input);
  const outWords = wordCount(output);
  // ceil(1.5 × n) == ceil(3n / 2) in integer arithmetic.
  const upper = Math.max(inWords + 4, Math.ceil((3 * inWords) / 2));
  if (outWords > upper) return false;
  // out < 0.5 × in  ⇔  2 × out < in
  if (inWords >= MIN_WORDS_FOR_LOWER_BOUND && 2 * outWords < inWords) return false;
  return true;
}

function wordCount(text: string): number {
  return splitWhitespace(text).length;
}

/**
 * Builds the cleanup user message:
 * `<vocabulary>a, b</vocabulary>\n<transcript>…</transcript>`.
 *
 * Vocabulary terms are trimmed and empty ones skipped. The `<vocabulary>`
 * element is omitted entirely when no terms remain.
 */
export function buildCleanupUserMessage(transcript: string, vocabulary: readonly string[]): string {
  const terms = vocabulary.map(trimUnicode).filter((t) => t.length > 0);
  const transcriptElement = `<transcript>${transcript}</transcript>`;
  return terms.length === 0
    ? transcriptElement
    : `<vocabulary>${terms.join(", ")}</vocabulary>\n${transcriptElement}`;
}

/**
 * `max_tokens` for a cleanup of `transcript`:
 * `min(4096, 2 × ceil(chars / 3) + 64)`, where `chars` counts code points.
 */
export function maxTokens(transcript: string): number {
  const estimated = Math.ceil(charCount(transcript) / 3);
  return Math.min(MAX_TOKENS_CAP, estimated * 2 + 64);
}
