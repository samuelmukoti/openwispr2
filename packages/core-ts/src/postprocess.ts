// Deterministic transcript post-processing (spec *Patterns → Post-processing
// algorithm*). Port of `crates/openwispr-core/src/postprocess.rs`. The steps,
// in order:
//
// 1. `stripArtifacts`: whisper tokens such as `[BLANK_AUDIO]`, `(silence)`
//    and C0 control characters other than `\n`/`\t`.
// 2. `normalizeWhitespace`: collapse spaces/tabs, drop spaces before
//    `, . ! ? ; :`, trim.
// 3. Filler removal (only when `options.removeFillers`), then step 2 again
//    and removal of any leading `,`.
// 4. Capitalization fix-up where a removed filler started a sentence.
// 5. Dictionary replacements (`./dictionary`).
//
// Steps 3 and 4 are implemented together by `removeFillers`.
//
// Regex semantics: flags `giu`, with Unicode lookarounds instead of `\b`
// (JS `\b` is ASCII-only), so `"Muséum"` and `"créer"` keep their `um`/`er`.

import { applyReplacements } from "./dictionary";
import { FILLER_WORDS } from "./generated/shared";
import type { PostProcessOptions } from "./types";
import {
  NOT_AFTER_WORD,
  NOT_BEFORE_WORD,
  charCount,
  escapeRegex,
  firstChar,
  isAlphabetic,
  isWhitespace,
  lastChar,
  trimEndMatches,
  trimStartMatches,
  trimUnicode,
} from "./unicode";

/**
 * Bracketed or parenthesized tokens made only of letters, spaces and
 * underscores. Digits (e.g. `(2)`, `[3]`) are not artifacts.
 */
const ARTIFACT_RE = /\[[\p{L}_ ]+\]|\([\p{L}_ ]+\)/gu;

/** C0 control characters except `\t` (0x09) and `\n` (0x0A). */
const CONTROL_RE = /[\x00-\x08\x0B-\x1F]/gu;

const SPACES_RE = /[ \t]+/gu;

const SPACE_BEFORE_PUNCT_RE = / +([,.!?;:])/gu;

/**
 * A filler as a whole word, with directly adjacent commas on both sides and
 * the spaces/tabs around them. Sentence punctuation after it is not consumed.
 */
const FILLER_RE: RegExp = (() => {
  // Stable sort: longest first, equal lengths keep the shared-list order.
  const words = [...FILLER_WORDS].sort((a, b) => charCount(b) - charCount(a));
  const alternation = words.map(escapeRegex).join("|");
  return new RegExp(
    `[ \\t]*(?:,[ \\t]*)?${NOT_AFTER_WORD}(?:${alternation})${NOT_BEFORE_WORD}(?:[ \\t]*,)?[ \\t]*`,
    "giu",
  );
})();

/**
 * Marks a letter that must be upper-cased. Safe as a sentinel because
 * `stripArtifacts` has already removed every C0 character but `\t`/`\n`.
 */
const CAPITALIZE_MARK = "\u0001";

/** Runs all five steps on a raw transcript. */
export function postprocess(text: string, options: PostProcessOptions): string {
  let out = normalizeWhitespace(stripArtifacts(text));
  if (options.removeFillers) {
    out = removeFillers(out);
  }
  if (options.replacements.length > 0) {
    out = applyReplacements(out, options.replacements);
  }
  return out;
}

/**
 * Step 1. Artifacts become a space (so neighbouring words don't merge);
 * control characters are removed outright.
 */
export function stripArtifacts(text: string): string {
  return text.replace(CONTROL_RE, "").replace(ARTIFACT_RE, " ");
}

/** Step 2. Newlines are kept; Unicode whitespace at either end is trimmed. */
export function normalizeWhitespace(text: string): string {
  return trimUnicode(text.replace(SPACES_RE, " ").replace(SPACE_BEFORE_PUNCT_RE, "$1"));
}

/**
 * Steps 3 and 4 on step-2 output: removes fillers, re-normalizes, strips a
 * leading `,`, then upper-cases the first letter after each removed filler
 * that started the text or followed `.`, `!` or `?`. No other character's
 * case is touched.
 */
export function removeFillers(text: string): string {
  const state = { out: "", pendingCapital: false };
  let last = 0;
  let removedAny = false;

  for (const m of text.matchAll(FILLER_RE)) {
    const start = m.index;
    pushSegment(state, text.slice(last, start));
    const before = trimEndMatches(
      state.out,
      (c) => isWhitespace(c) || c === "," || c === CAPITALIZE_MARK,
    );
    if (before.length === 0 || /[.!?]$/u.test(before)) {
      state.pendingCapital = true;
    }
    // Separate the neighbours unless a space/newline already does.
    const tail = lastChar(state.out);
    if (tail !== undefined && !isWhitespace(tail)) {
      state.out += " ";
    }
    last = start + m[0].length;
    removedAny = true;
  }
  if (!removedAny) {
    return text;
  }
  pushSegment(state, text.slice(last));

  const normalized = trimStartMatches(
    normalizeWhitespace(state.out),
    (c) => c === "," || isWhitespace(c),
  );
  return applyCapitalizeMarks(normalized);
}

/**
 * Appends `segment`, putting {@link CAPITALIZE_MARK} before its first char if
 * a capital is pending and that char is a letter. An empty segment (two
 * adjacent fillers) keeps the capital pending for the next one.
 */
function pushSegment(state: { out: string; pendingCapital: boolean }, segment: string): void {
  const first = firstChar(segment);
  if (first === undefined) return;
  if (state.pendingCapital && isAlphabetic(first)) {
    state.out += CAPITALIZE_MARK;
  }
  state.pendingCapital = false;
  state.out += segment;
}

function applyCapitalizeMarks(text: string): string {
  let out = "";
  let capitalizeNext = false;
  for (const c of text) {
    if (capitalizeNext) {
      // Full mapping, like Rust `char::to_uppercase` (`ß` → `SS`).
      out += c.toUpperCase();
      capitalizeNext = false;
    } else if (c === CAPITALIZE_MARK) {
      capitalizeNext = true;
    } else {
      out += c;
    }
  }
  return out;
}
