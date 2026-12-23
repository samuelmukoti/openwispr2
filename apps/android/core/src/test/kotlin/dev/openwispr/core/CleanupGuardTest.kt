package dev.openwispr.core

import dev.openwispr.core.CleanupGuard.accept
import dev.openwispr.core.CleanupGuard.maxTokens
import dev.openwispr.core.CleanupGuard.userMessage
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/** The unit tests of `crates/openwispr-core/src/cleanup_guard.rs`. */
class CleanupGuardTest {
  /** `n` distinct words. */
  private fun words(n: Int): String = (0 until n).joinToString(" ") { "w$it" }

  @Test
  fun acceptsNormalCleanup() {
    assertTrue(accept("um so i think we should go to the store", "So I think we should go to the store."))
    assertTrue(accept("hello world", "Hello, world."))
    assertTrue(accept(words(10), words(10)))
  }

  @Test
  fun rejectsEmptyOutput() {
    assertFalse(accept("hello world", ""))
  }

  @Test
  fun rejectsWhitespaceOnlyOutput() {
    assertFalse(accept("hello world", "  \n\t "))
  }

  @Test
  fun rejectsEchoedTags() {
    val input = "send the report today"
    assertFalse(accept(input, "<transcript>Send the report today.</transcript>"))
    assertFalse(accept(input, "Send the report today.</transcript>"))
    assertFalse(accept(input, "<transcript Send the report today."))
    assertFalse(accept(input, "<vocabulary>x</vocabulary> Send the report today."))
    assertTrue(accept(input, "Send the report <today>."))
  }

  @Test
  fun upperBoundUsesPlusFourForShortInputs() {
    // in = 2: max(6, 3) = 6.
    assertTrue(accept(words(2), words(6)))
    assertFalse(accept(words(2), words(7)))
    // in = 0: max(4, 0) = 4.
    assertTrue(accept("", words(4)))
    assertFalse(accept("   ", words(5)))
  }

  @Test
  fun upperBoundUsesOneAndAHalfForLongInputs() {
    // in = 9: max(13, ceil(13.5) = 14) = 14.
    assertTrue(accept(words(9), words(14)))
    assertFalse(accept(words(9), words(15)))
    // in = 20: max(24, 30) = 30.
    assertTrue(accept(words(20), words(30)))
    assertFalse(accept(words(20), words(31)))
  }

  @Test
  fun shortQuestionAnsweredAtLengthIsRejected() {
    val answer = "Paris is the capital of France and has been for many centuries now."
    assertFalse(accept("what is the capital of france", answer))
  }

  @Test
  fun lowerBoundAppliesFromEightWords() {
    // in = 8: out must be >= 4.
    assertTrue(accept(words(8), words(4)))
    assertFalse(accept(words(8), words(3)))
    // in = 9: out must be >= 4.5, i.e. 5.
    assertTrue(accept(words(9), words(5)))
    assertFalse(accept(words(9), words(4)))
  }

  @Test
  fun lowerBoundSkippedBelowEightWords() {
    assertTrue(accept(words(7), words(1)))
  }

  @Test
  fun wordsAreWhitespaceTokens() {
    // Tabs, newlines and runs of spaces all separate words; punctuation
    // attached to a word does not add one.
    assertTrue(accept("a b", "one,\ttwo\n\nthree   four. five! six?"))
    assertFalse(accept("a b", "one two three four five six seven"))
  }

  @Test
  fun systemPromptIsLoadedAndTrimmed() {
    assertTrue(CleanupGuard.SYSTEM_PROMPT.startsWith("You clean up dictated text."))
    assertTrue(CleanupGuard.SYSTEM_PROMPT.endsWith("commentary."))
  }

  @Test
  fun userMessageWithVocabulary() {
    assertEquals(
      "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>hello open whisper</transcript>",
      userMessage("hello open whisper", listOf("OpenWispr", "Tauri")),
    )
  }

  @Test
  fun userMessageOmitsEmptyVocabulary() {
    assertEquals("<transcript>hi</transcript>", userMessage("hi", emptyList()))
    assertEquals("<transcript>hi</transcript>", userMessage("hi", listOf("  ", "")))
    assertEquals(
      "<vocabulary>a, b</vocabulary>\n<transcript>hi</transcript>",
      userMessage("hi", listOf(" a ", "", "b")),
    )
  }

  @Test
  fun maxTokensFormula() {
    assertEquals(64, maxTokens(""))
    assertEquals(66, maxTokens("a"))
    assertEquals(66, maxTokens("abc"))
    assertEquals(68, maxTokens("abcd"))
    // Code points, not bytes: 3 × 'é' is one estimated token.
    assertEquals(66, maxTokens("ééé"))
    // Code points, not UTF-16 units: 3 astral chars (6 units) are one estimated token.
    assertEquals(66, maxTokens("😀😀😀"))
    // 2 × 2016 + 64 = 4096 exactly; one more token is capped.
    assertEquals(4096, maxTokens("x".repeat(6048)))
    assertEquals(4096, maxTokens("x".repeat(6051)))
    assertEquals(4096, maxTokens("x".repeat(100_000)))
  }
}
