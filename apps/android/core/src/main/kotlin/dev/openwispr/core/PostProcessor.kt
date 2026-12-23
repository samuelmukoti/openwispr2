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
// 5. Dictionary replacements (`Dictionary`).
//
// Steps 3 and 4 are implemented together by `removeFillers`.
//
// Regex semantics: IGNORE_CASE (Kotlin adds UNICODE_CASE) plus `(?U)`, so `\b`
// is Unicode-aware and `"Muséum"` and `"créer"` keep their `um`/`er`.

package dev.openwispr.core

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/** Options for [PostProcessor.postprocess]. Field names match the conformance vectors and settings. */
@Serializable
data class PostProcessOptions(
  /** Steps 3 and 4. `true` in `rules`/`llm` cleanup modes, `false` in `raw`. */
  val removeFillers: Boolean = false,
  /** Step 5. */
  val replacements: List<Replacement> = emptyList(),
)

object PostProcessor {
  /** Filler words loaded from `shared/filler-words.json` (a classpath resource). */
  val fillerWords: List<String> by lazy {
    Json.decodeFromString<List<String>>(readResource("/filler-words.json"))
  }

  /**
   * Bracketed or parenthesized tokens made only of letters, spaces and
   * underscores. Digits (e.g. `(2)`, `[3]`) are not artifacts.
   */
  private val ARTIFACT_RE = Regex("""\[[\p{L}_ ]+\]|\([\p{L}_ ]+\)""")

  /** C0 control characters except `\t` (0x09) and `\n` (0x0A). */
  private val CONTROL_RE = Regex("""[\x00-\x08\x0B-\x1F]""")

  private val SPACES_RE = Regex("""[ \t]+""")

  private val SPACE_BEFORE_PUNCT_RE = Regex(""" +([,.!?;:])""")

  /**
   * A filler as a whole word, with directly adjacent commas on both sides and
   * the spaces/tabs around them. Sentence punctuation after it is not consumed.
   */
  private val FILLER_RE: Regex by lazy {
    // sortedByDescending is stable: equal lengths keep the shared-list order.
    val alternation = fillerWords
      .sortedByDescending { it.codePointLength() }
      .joinToString("|") { Regex.escape(it) }
    unicodeRegex(
      """[ \t]*(?:,[ \t]*)?\b(?:$alternation)\b(?:[ \t]*,)?[ \t]*""",
      RegexOption.IGNORE_CASE,
    )
  }

  /**
   * Marks a letter that must be upper-cased. Safe as a sentinel because
   * [stripArtifacts] has already removed every C0 character but `\t`/`\n`.
   */
  private const val CAPITALIZE_MARK = '\u0001'

  /** Runs all five steps on a raw transcript. */
  fun postprocess(text: String, options: PostProcessOptions): String {
    var out = normalizeWhitespace(stripArtifacts(text))
    if (options.removeFillers) {
      out = removeFillers(out)
    }
    if (options.replacements.isNotEmpty()) {
      out = Dictionary.applyReplacements(out, options.replacements)
    }
    return out
  }

  /**
   * Step 1. Artifacts become a space (so neighbouring words don't merge);
   * control characters are removed outright.
   */
  fun stripArtifacts(text: String): String =
    ARTIFACT_RE.replace(CONTROL_RE.replace(text, ""), " ")

  /** Step 2. Newlines are kept; Unicode whitespace at either end is trimmed. */
  fun normalizeWhitespace(text: String): String =
    SPACE_BEFORE_PUNCT_RE
      .replace(SPACES_RE.replace(text, " ")) { it.groupValues[1] }
      .trimRust()

  /**
   * Steps 3 and 4 on step-2 output: removes fillers, re-normalizes, strips a
   * leading `,`, then upper-cases the first letter after each removed filler
   * that started the text or followed `.`, `!` or `?`. No other character's
   * case is touched.
   */
  fun removeFillers(text: String): String {
    val out = StringBuilder(text.length)
    var last = 0
    var pendingCapital = false
    var removedAny = false

    for (m in FILLER_RE.findAll(text)) {
      pendingCapital = pushSegment(out, text.substring(last, m.range.first), pendingCapital)
      val before = out.trimEnd { isRustWhitespace(it) || it == ',' || it == CAPITALIZE_MARK }
      if (before.isEmpty() || before.last() in ".!?") {
        pendingCapital = true
      }
      // Separate the neighbours unless a space/newline already does.
      if (out.isNotEmpty() && !isRustWhitespace(out.last())) {
        out.append(' ')
      }
      last = m.range.last + 1
      removedAny = true
    }
    if (!removedAny) {
      return text
    }
    pushSegment(out, text.substring(last), pendingCapital)

    val normalized = normalizeWhitespace(out.toString())
      .trimStart { it == ',' || isRustWhitespace(it) }
    return applyCapitalizeMarks(normalized)
  }

  /**
   * Appends [segment], putting [CAPITALIZE_MARK] before its first code point if
   * a capital is pending and that code point is a letter. Returns the new
   * pending state: an empty segment (two adjacent fillers) keeps the capital
   * pending for the next one.
   */
  private fun pushSegment(out: StringBuilder, segment: String, pendingCapital: Boolean): Boolean {
    if (segment.isEmpty()) return pendingCapital
    if (pendingCapital && Character.isAlphabetic(segment.codePointAt(0))) {
      out.append(CAPITALIZE_MARK)
    }
    out.append(segment)
    return false
  }

  private fun applyCapitalizeMarks(text: String): String {
    val out = StringBuilder(text.length)
    var i = 0
    while (i < text.length) {
      val cp = text.codePointAt(i)
      i += Character.charCount(cp)
      if (cp == CAPITALIZE_MARK.code) {
        if (i < text.length) {
          val next = text.codePointAt(i)
          i += Character.charCount(next)
          // Full mapping, like Rust `char::to_uppercase` (`ß` → `SS`).
          out.append(String(Character.toChars(next)).uppercase())
        }
      } else {
        out.appendCodePoint(cp)
      }
    }
    return out.toString()
  }
}
