// Unicode helpers matching the Rust standard library and `regex` crate
// semantics used by `crates/openwispr-core`. Kotlin's own `Char.isWhitespace`
// and `String.trim` differ from Rust's `White_Space` (they include U+001C..U+001F
// and miss U+0085), so the ports use these instead.

package dev.openwispr.core

import java.util.regex.PatternSyntaxException

/**
 * Compiles [pattern] with an inline `(?U)` (UNICODE_CHARACTER_CLASS), so `\w`
 * and `\b` are Unicode-aware like the Rust `regex` crate.
 *
 * Android's ICU-backed `java.util.regex` does not accept the `U` flag, but its
 * `\w` and `\b` are already Unicode-aware, so the pattern is retried without it.
 */
internal fun unicodeRegex(pattern: String, vararg options: RegexOption): Regex {
  val optionSet = options.toSet()
  return try {
    Regex("(?U)$pattern", optionSet)
  } catch (_: PatternSyntaxException) {
    Regex(pattern, optionSet)
  }
}

/** Rust `char::is_whitespace`: the Unicode `White_Space` property. */
internal fun isRustWhitespace(codePoint: Int): Boolean =
  when (codePoint) {
    in 0x09..0x0D, 0x20, 0x85, 0xA0, 0x1680, in 0x2000..0x200A,
    0x2028, 0x2029, 0x202F, 0x205F, 0x3000 -> true
    else -> false
  }

internal fun isRustWhitespace(ch: Char): Boolean = isRustWhitespace(ch.code)

/** Rust `str::trim`. All `White_Space` code points are in the BMP. */
internal fun String.trimRust(): String = trim { isRustWhitespace(it) }

/** Rust `str::split_whitespace`. */
internal fun String.splitRustWhitespace(): List<String> {
  val words = mutableListOf<String>()
  var start = -1
  for (i in indices) {
    if (isRustWhitespace(this[i])) {
      if (start >= 0) words.add(substring(start, i))
      start = -1
    } else if (start < 0) {
      start = i
    }
  }
  if (start >= 0) words.add(substring(start))
  return words
}

/** Number of Unicode code points (Rust `str::chars().count()`). */
internal fun String.codePointLength(): Int = codePointCount(0, length)

/** Reads a UTF-8 classpath resource such as `/filler-words.json`. */
internal fun readResource(path: String): String {
  val stream = PostProcessor::class.java.getResourceAsStream(path)
    ?: error("classpath resource $path is missing from the :core jar")
  return stream.use { it.readBytes().toString(Charsets.UTF_8) }
}
