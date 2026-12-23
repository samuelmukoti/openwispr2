package dev.openwispr.core

import dev.openwispr.core.Dictionary.VOCABULARY_PROMPT_MAX_CHARS
import dev.openwispr.core.Dictionary.applyReplacements
import dev.openwispr.core.Dictionary.vocabularyPrompt
import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/** The unit tests of `crates/openwispr-core/src/dictionary.rs`. */
class DictionaryTest {
  private fun rules(vararg pairs: Pair<String, String>): List<Replacement> =
    pairs.map { (from, to) -> Replacement(from, to) }

  @Test
  fun longestPhraseWinsRegardlessOfRuleOrder() {
    val r = rules("new york" to "New York", "new york city" to "NYC")
    assertEquals("I love NYC and New York", applyReplacements("I love new york city and new york", r))
  }

  @Test
  fun overlappingPrefixCollision() {
    val r = rules("ai" to "AI", "ai agent" to "AI-Agent")
    assertEquals("an AI-Agent and AI", applyReplacements("an ai agent and ai", r))
  }

  @Test
  fun equalLengthDuplicatesEarlierRuleWins() {
    val r = rules("gpt" to "GPT", "GPT" to "gpt-x")
    assertEquals("use GPT", applyReplacements("use gpt", r))
  }

  @Test
  fun outputIsNotReMatched() {
    val r = rules("js" to "JavaScript", "javascript" to "JS")
    assertEquals("JavaScript and JS", applyReplacements("js and javascript", r))
  }

  @Test
  fun outputContainingAnotherFromIsNotExpanded() {
    val r = rules("a" to "a b", "b" to "c")
    assertEquals("a b c", applyReplacements("a b", r))
  }

  @Test
  fun toIsVerbatimWithoutGroupExpansion() {
    val r = rules("my price" to "\$1.99 \${0} \$\$ \\1")
    assertEquals("\$1.99 \${0} \$\$ \\1", applyReplacements("my price", r))
  }

  @Test
  fun wholePhraseCaseInsensitiveUnicode() {
    val r = rules("naïve bayes" to "Naive Bayes", "fé" to "FÉ")
    assertEquals("Naive Bayes café FÉ", applyReplacements("NAÏVE BAYES café fé", r))
  }

  @Test
  fun metacharactersAreEscapedAndNonWordEdgesMatch() {
    val r = rules("node.js" to "Node.js", "c++" to "C++", ".net" to ".NET")
    assertEquals(
      "nodexjs Node.js C++ code, x.net .NET c++x",
      applyReplacements("nodexjs node.js c++ code, x.net .net c++x", r),
    )
  }

  @Test
  fun quoteTerminatorInFromIsEscaped() {
    val r = rules("a\\Eb" to "X")
    assertEquals("X ok", applyReplacements("a\\Eb ok", r))
  }

  @Test
  fun fromWhitespaceIsCollapsedAndEmptyFromIgnored() {
    val r = rules("  open   whisper " to "OpenWispr", "   " to "X", "" to "Y")
    assertEquals("OpenWispr ok", applyReplacements("open whisper ok", r))
    assertTrue(Replacer(rules("" to "Y", " " to "Z")).isEmpty())
    assertFalse(Replacer(rules("a" to "b")).isEmpty())
  }

  @Test
  fun noRulesReturnsTextUnchanged() {
    assertEquals("hello", applyReplacements("hello", emptyList()))
  }

  @Test
  fun replacementSerializationIsCamelCaseAndLenient() {
    assertEquals(Replacement("a", ""), Json.decodeFromString<Replacement>("""{"from":"a"}"""))
  }

  @Test
  fun promptJoinsTermsAndSkipsEmpty() {
    assertEquals("OpenWispr, Tauri", vocabularyPrompt(listOf("OpenWispr", "  ", " Tauri ")))
    assertNull(vocabularyPrompt(emptyList()))
    assertNull(vocabularyPrompt(listOf("", " ")))
  }

  @Test
  fun promptIsBoundedAndKeepsNewestTerms() {
    // 100 terms "t000".."t099": each 4 chars + 2 separator.
    val terms = (0 until 100).map { "t%03d".format(it) }
    val prompt = checkNotNull(vocabularyPrompt(terms))
    assertTrue(prompt.codePointLength() <= VOCABULARY_PROMPT_MAX_CHARS)
    // 100 * 4 + 99 * 2 = 598 fits exactly; add one more and the oldest goes.
    assertEquals(598, prompt.codePointLength())

    val more = checkNotNull(vocabularyPrompt(terms + "t100"))
    assertTrue(more.codePointLength() <= VOCABULARY_PROMPT_MAX_CHARS)
    assertTrue(more.startsWith("t001, "), more)
    assertTrue(more.endsWith(", t100"), more)
    assertFalse(more.contains("t000"))
  }

  @Test
  fun promptBoundCountsCodePointsNotUtf16Units() {
    // 300 astral code points are 600 UTF-16 units.
    val term = "😀".repeat(300)
    assertEquals(term, vocabularyPrompt(listOf(term, term)))
    val accented = "é".repeat(300)
    assertEquals(accented, vocabularyPrompt(listOf(accented, accented)))
  }

  @Test
  fun promptDropsOlderTermsOnceOneDoesNotFit() {
    val big = "x".repeat(590)
    // "new" (3) + ", " + big (590) = 595; ", older" would make it 602.
    assertEquals("$big, new", vocabularyPrompt(listOf("older", big, "new")))
    // A newest term that alone exceeds the bound ends the scan.
    assertNull(vocabularyPrompt(listOf("a", "y".repeat(601))))
  }
}
