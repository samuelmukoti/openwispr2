// Unicode helpers matching the Rust standard library and `regex` crate
// semantics used by `crates/openwispr-core`.

/**
 * A "word character" for boundary checks, used in lookarounds instead of `\b`
 * because JS `\b` is ASCII-only even with the `u` flag.
 */
export const WORD_CHAR_CLASS = String.raw`[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}]`;

/** Equivalent of a leading Unicode `\b` before a word character. */
export const NOT_AFTER_WORD = `(?<!${WORD_CHAR_CLASS})`;

/** Equivalent of a trailing Unicode `\b` after a word character. */
export const NOT_BEFORE_WORD = `(?!${WORD_CHAR_CLASS})`;

const WHITESPACE_RE = /^\p{White_Space}$/u;
const ALPHABETIC_RE = /^\p{Alphabetic}$/u;
const WHITESPACE_RUN_RE = /\p{White_Space}+/u;
const TRIM_RE = /^\p{White_Space}+|\p{White_Space}+$/gu;

/**
 * Escapes every character that is syntax in a `u`-flag pattern. Under `u`,
 * escaping anything else (e.g. `-` outside a class) is a SyntaxError.
 */
export function escapeRegex(text: string): string {
  return text.replace(/[\\^$.*+?()[\]{}|/]/g, "\\$&");
}

/** Rust `char::is_whitespace` (the Unicode `White_Space` property). */
export function isWhitespace(ch: string): boolean {
  return WHITESPACE_RE.test(ch);
}

/** Rust `char::is_alphabetic` (the Unicode `Alphabetic` property). */
export function isAlphabetic(ch: string): boolean {
  return ALPHABETIC_RE.test(ch);
}

/** Rust `str::trim`: strips `White_Space` (unlike JS `trim`, keeps U+FEFF). */
export function trimUnicode(text: string): string {
  return text.replace(TRIM_RE, "");
}

/** Rust `str::split_whitespace`. */
export function splitWhitespace(text: string): string[] {
  return text.split(WHITESPACE_RUN_RE).filter((t) => t.length > 0);
}

/** Number of Unicode code points (Rust `str::chars().count()`). */
export function charCount(text: string): number {
  let n = 0;
  for (const _ of text) n++;
  return n;
}

/** First code point of `text`, or `undefined` when empty. */
export function firstChar(text: string): string | undefined {
  const cp = text.codePointAt(0);
  return cp === undefined ? undefined : String.fromCodePoint(cp);
}

/** Last code point of `text`, or `undefined` when empty. */
export function lastChar(text: string): string | undefined {
  if (text.length === 0) return undefined;
  const low = text.charCodeAt(text.length - 1);
  const high = text.length >= 2 ? text.charCodeAt(text.length - 2) : 0;
  const isPair = low >= 0xdc00 && low <= 0xdfff && high >= 0xd800 && high <= 0xdbff;
  return isPair ? text.slice(-2) : text.slice(-1);
}

/** Rust `str::trim_end_matches(pred)` over code points. */
export function trimEndMatches(text: string, pred: (ch: string) => boolean): string {
  let out = text;
  for (let ch = lastChar(out); ch !== undefined && pred(ch); ch = lastChar(out)) {
    out = out.slice(0, out.length - ch.length);
  }
  return out;
}

/** Rust `str::trim_start_matches(pred)` over code points. */
export function trimStartMatches(text: string, pred: (ch: string) => boolean): string {
  let out = text;
  for (let ch = firstChar(out); ch !== undefined && pred(ch); ch = firstChar(out)) {
    out = out.slice(ch.length);
  }
  return out;
}
