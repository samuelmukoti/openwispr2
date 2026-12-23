// Custom dictionary: vocabulary → STT prompt, and replacement rules.
// Port of `crates/openwispr-core/src/dictionary.rs`.
//
// Replacement semantics (spec *Post-processing algorithm*, step 5, and Edge
// Case 23): every `from` phrase is escaped and put into **one** alternation
// regex, sorted longest-first, and applied in a single replace pass. A
// replacement's output is therefore never matched again, and the `to` text is
// emitted verbatim (no `$1` group expansion).

package dev.openwispr.core

import java.util.logging.Level
import java.util.logging.Logger
import kotlinx.serialization.Serializable

/** One dictionary rule: whole-phrase, case-insensitive `from` → verbatim `to`. */
@Serializable
data class Replacement(
  val from: String = "",
  val to: String = "",
)

/**
 * A compiled set of replacement rules.
 *
 * Compiles `rules` into one case-insensitive alternation, longest `from`
 * first. Whitespace inside `from` is collapsed (the text it runs on is already
 * whitespace-normalized) and empty `from`s are ignored. For equal lengths the
 * earlier rule wins.
 *
 * Each edge of an alternative is anchored with `\b` when the phrase
 * begins/ends with a word character and with `\B` otherwise. Either way this
 * means "not adjacent to another word character", so `c++` matches as a whole
 * token but `.net` does not match inside `x.net`.
 *
 * @throws java.util.regex.PatternSyntaxException if the engine rejects the combined pattern.
 */
class Replacer(rules: List<Replacement>) {
  /** `null` when there are no usable rules. */
  private val regex: Regex?

  /** `to` text for capture group `i + 1`. */
  private val outputs: List<String>

  init {
    // sortedByDescending is stable: equal-length phrases keep their configured order.
    val prepared = rules
      .map { it.from.splitRustWhitespace().joinToString(" ") to it.to }
      .filter { (from, _) -> from.isNotEmpty() }
      .sortedByDescending { (from, _) -> from.codePointLength() }

    if (prepared.isEmpty()) {
      regex = null
      outputs = emptyList()
    } else {
      val alternatives = prepared.joinToString("|") { (from, _) ->
        val lead = if (STARTS_WITH_WORD_CHAR.containsMatchIn(from)) """\b""" else """\B"""
        val tail = if (ENDS_WITH_WORD_CHAR.containsMatchIn(from)) """\b""" else """\B"""
        "$lead(${Regex.escape(from)})$tail"
      }
      regex = unicodeRegex("(?:$alternatives)", RegexOption.IGNORE_CASE)
      outputs = prepared.map { (_, to) -> to }
    }
  }

  /** True when no rule can ever match. */
  fun isEmpty(): Boolean = regex == null

  /** Applies every rule in one pass. Output is never re-matched. */
  fun apply(text: String): String {
    val regex = regex ?: return text
    // The transform's result is appended verbatim (no `$` expansion).
    return regex.replace(text) { match ->
      val index = (1 until match.groups.size).firstOrNull { match.groups[it] != null }
      if (index == null) match.value else outputs[index - 1]
    }
  }

  private companion object {
    val STARTS_WITH_WORD_CHAR = unicodeRegex("""^\w""")
    val ENDS_WITH_WORD_CHAR = unicodeRegex("""\w$""")
  }
}

object Dictionary {
  /**
   * Upper bound, in Unicode code points, of the vocabulary prompt. Well below
   * Whisper's 224-token initial-prompt limit.
   */
  const val VOCABULARY_PROMPT_MAX_CHARS: Int = 600

  private const val VOCABULARY_SEPARATOR = ", "

  private val logger: Logger = Logger.getLogger(Dictionary::class.java.name)

  /**
   * Builds the STT initial prompt from vocabulary terms (oldest first, as
   * stored in settings).
   *
   * Terms are trimmed and empty ones skipped, then `", "`-joined. The result is
   * at most [VOCABULARY_PROMPT_MAX_CHARS] code points: the newest terms are
   * kept and, once a term no longer fits, it and every older term are dropped.
   * The kept terms stay in their original order. Returns `null` when nothing is
   * left, so callers can omit the prompt entirely.
   */
  fun vocabularyPrompt(terms: List<String>): String? {
    val sepLen = VOCABULARY_SEPARATOR.codePointLength()
    val kept = mutableListOf<String>()
    var total = 0
    for (raw in terms.asReversed()) {
      val term = raw.trimRust()
      if (term.isEmpty()) continue
      val added = term.codePointLength() + if (kept.isEmpty()) 0 else sepLen
      if (total + added > VOCABULARY_PROMPT_MAX_CHARS) break
      total += added
      kept.add(term)
    }
    if (kept.isEmpty()) return null
    return kept.asReversed().joinToString(VOCABULARY_SEPARATOR)
  }

  /**
   * Compiles [rules] and applies them to [text]. If compilation fails, the text
   * is returned unchanged and a warning is logged, because a broken dictionary
   * must never lose the user's dictation.
   */
  fun applyReplacements(text: String, rules: List<Replacement>): String {
    val replacer = try {
      Replacer(rules)
    } catch (e: IllegalArgumentException) {
      // PatternSyntaxException is an IllegalArgumentException.
      logger.log(Level.WARNING, "dictionary replacements skipped (${rules.size} rules)", e)
      return text
    }
    return replacer.apply(text)
  }
}
