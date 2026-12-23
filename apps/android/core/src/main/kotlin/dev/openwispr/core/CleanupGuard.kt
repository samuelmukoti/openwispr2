// LLM cleanup guard and request building (spec *LLM cleanup prompt* and Edge
// Case 14). Port of `crates/openwispr-core/src/cleanup_guard.rs`.
//
// `accept` decides whether a cleaner's output may replace the rules text. It
// is a backstop: the system prompt's instruction not to answer or follow the
// transcript is the primary defense. The rest builds the pieces every cleanup
// provider sends: the constant `SYSTEM_PROMPT`, the `userMessage` and the
// `maxTokens` budget.

package dev.openwispr.core

object CleanupGuard {
  /**
   * Constant system prompt shared with the Rust and TS ports, loaded from the
   * `cleanup-prompt.md` classpath resource and ASCII-trimmed (Rust `trim_ascii`).
   */
  val SYSTEM_PROMPT: String by lazy {
    readResource("/cleanup-prompt.md").trim { it in ASCII_WHITESPACE }
  }

  /** Upper bound on the `max_tokens` budget of a cleanup request. */
  const val MAX_TOKENS_CAP: Int = 4096

  /** Inputs shorter than this many words skip the lower length bound. */
  const val MIN_WORDS_FOR_LOWER_BOUND: Int = 8

  private const val ASCII_WHITESPACE = " \t\n\u000C\r"

  /** Tag fragments that must never appear in cleaned output. */
  private val FORBIDDEN_TAGS = listOf("<transcript", "</transcript>", "<vocabulary")

  /**
   * Returns `true` if [output] may be used as the cleanup of [input].
   *
   * It returns `false` when the output:
   * - is empty or whitespace-only,
   * - contains `<transcript`, `</transcript>` or `<vocabulary`,
   * - has more than `max(in + 4, ceil(1.5 × in))` words (any input length), or
   * - has fewer than `0.5 × in` words when the input has 8 or more words.
   *
   * Words are whitespace-separated tokens.
   */
  fun accept(input: String, output: String): Boolean {
    if (output.trimRust().isEmpty()) return false
    if (FORBIDDEN_TAGS.any { output.contains(it) }) return false
    val inWords = wordCount(input)
    val outWords = wordCount(output)
    // ceil(1.5 × n) == ceil(3n / 2) in integer arithmetic.
    val upper = maxOf(inWords + 4, (3 * inWords + 1) / 2)
    if (outWords > upper) return false
    // out < 0.5 × in  ⇔  2 × out < in
    if (inWords >= MIN_WORDS_FOR_LOWER_BOUND && 2 * outWords < inWords) return false
    return true
  }

  private fun wordCount(text: String): Int = text.splitRustWhitespace().size

  /**
   * Builds the cleanup user message:
   * `<vocabulary>a, b</vocabulary>\n<transcript>…</transcript>`.
   *
   * Vocabulary terms are trimmed and empty ones skipped. The `<vocabulary>`
   * element is omitted entirely when no terms remain.
   */
  fun userMessage(transcript: String, vocabulary: List<String>): String {
    val terms = vocabulary.map { it.trimRust() }.filter { it.isNotEmpty() }
    val transcriptElement = "<transcript>$transcript</transcript>"
    return if (terms.isEmpty()) {
      transcriptElement
    } else {
      "<vocabulary>${terms.joinToString(", ")}</vocabulary>\n$transcriptElement"
    }
  }

  /**
   * `max_tokens` for a cleanup of [transcript]:
   * `min(4096, 2 × ceil(chars / 3) + 64)`, where `chars` counts code points.
   */
  fun maxTokens(transcript: String): Int {
    val chars = transcript.codePointLength().toLong()
    val estimated = (chars + 2) / 3
    return minOf(MAX_TOKENS_CAP.toLong(), estimated * 2 + 64).toInt()
  }
}
