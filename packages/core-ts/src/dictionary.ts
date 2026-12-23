// Custom dictionary: vocabulary → STT prompt, and replacement rules.
// Port of `crates/openwispr-core/src/dictionary.rs`.
//
// Replacement semantics (spec *Post-processing algorithm*, step 5, and Edge
// Case 23): every `from` phrase is escaped and put into **one** alternation
// regex, sorted longest-first, and applied in a single replace pass. A
// replacement's output is therefore never matched again, and the `to` text is
// emitted verbatim (no `$1` group expansion).

import type { Replacement } from "./types";
import {
  NOT_AFTER_WORD,
  NOT_BEFORE_WORD,
  charCount,
  escapeRegex,
  splitWhitespace,
  trimUnicode,
} from "./unicode";

/**
 * Upper bound, in Unicode code points, of the vocabulary prompt. Well below
 * Whisper's 224-token initial-prompt limit.
 */
export const VOCABULARY_PROMPT_MAX_CHARS = 600;

const VOCABULARY_SEPARATOR = ", ";

/**
 * Builds the STT initial prompt from vocabulary terms (oldest first, as
 * stored in settings).
 *
 * Terms are trimmed and empty ones skipped, then `", "`-joined. The result is
 * at most {@link VOCABULARY_PROMPT_MAX_CHARS} code points: the newest terms
 * are kept and, once a term no longer fits, it and every older term are
 * dropped. The kept terms stay in their original order. Returns `undefined`
 * when nothing is left, so callers can omit the prompt entirely.
 */
export function vocabularyPrompt(terms: readonly string[]): string | undefined {
  const sepLen = charCount(VOCABULARY_SEPARATOR);
  const kept: string[] = [];
  let total = 0;
  for (let i = terms.length - 1; i >= 0; i--) {
    const term = trimUnicode(terms[i] ?? "");
    if (term.length === 0) continue;
    const added = charCount(term) + (kept.length === 0 ? 0 : sepLen);
    if (total + added > VOCABULARY_PROMPT_MAX_CHARS) break;
    total += added;
    kept.push(term);
  }
  if (kept.length === 0) return undefined;
  return kept.reverse().join(VOCABULARY_SEPARATOR);
}

/** A compiled set of replacement rules. */
export class Replacer {
  /** `undefined` when there are no usable rules. */
  readonly #regex: RegExp | undefined;
  /** `to` text for capture group `i + 1`. */
  readonly #outputs: readonly string[];

  /**
   * Compiles `rules` into one case-insensitive alternation, longest `from`
   * first. Whitespace inside `from` is collapsed (the text it runs on is
   * already whitespace-normalized) and empty `from`s are ignored. For equal
   * lengths the earlier rule wins.
   *
   * Each alternative is wrapped in "not adjacent to another word character"
   * lookarounds (Rust uses `\b`/`\B` depending on the phrase's edge
   * characters, which means the same thing), so `c++` matches as a whole
   * token but `.net` does not match inside `x.net`.
   *
   * @throws {SyntaxError} if the engine rejects the combined pattern.
   */
  constructor(rules: readonly Replacement[]) {
    const prepared = rules
      .map((r) => ({ from: splitWhitespace(r.from).join(" "), to: r.to }))
      .filter((r) => r.from.length > 0)
      .map((r) => ({ ...r, len: charCount(r.from) }));
    // Array.prototype.sort is stable: equal-length phrases keep their order.
    prepared.sort((a, b) => b.len - a.len);

    if (prepared.length === 0) {
      this.#regex = undefined;
      this.#outputs = [];
      return;
    }
    const alternatives = prepared.map(
      (r) => `${NOT_AFTER_WORD}(${escapeRegex(r.from)})${NOT_BEFORE_WORD}`,
    );
    this.#regex = new RegExp(`(?:${alternatives.join("|")})`, "giu");
    this.#outputs = prepared.map((r) => r.to);
  }

  /** True when no rule can ever match. */
  isEmpty(): boolean {
    return this.#regex === undefined;
  }

  /** Applies every rule in one pass. Output is never re-matched. */
  apply(text: string): string {
    const regex = this.#regex;
    if (regex === undefined) return text;
    const outputs = this.#outputs;
    // A replacer function's return value is inserted verbatim (no `$` expansion).
    return text.replace(regex, (match: string, ...groups: unknown[]) => {
      for (let i = 0; i < outputs.length; i++) {
        if (groups[i] !== undefined) return outputs[i] ?? match;
      }
      return match;
    });
  }
}

/**
 * Compiles `rules` and applies them to `text`. If compilation fails, the text
 * is returned unchanged, because a broken dictionary must never lose the
 * user's dictation.
 */
export function applyReplacements(text: string, rules: readonly Replacement[]): string {
  let replacer: Replacer;
  try {
    replacer = new Replacer(rules);
  } catch {
    return text;
  }
  return replacer.apply(text);
}
