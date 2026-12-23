package dev.openwispr.core

import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/** The unit tests of `crates/openwispr-core/src/postprocess.rs`. */
class PostProcessorTest {
  private fun rulesMode(text: String): String =
    PostProcessor.postprocess(text, PostProcessOptions(removeFillers = true))

  @Test
  fun fillerListIsLoaded() {
    assertTrue("um" in PostProcessor.fillerWords)
    assertTrue(PostProcessor.fillerWords.all { it.isNotEmpty() })
  }

  @Test
  fun workedExample() {
    assertEquals("So I think we should go", rulesMode("um so I think, uh, we should go"))
  }

  @Test
  fun noFillerReturnsTextUnchanged() {
    assertEquals("hello world.", PostProcessor.removeFillers("hello world."))
  }

  @Test
  fun markBeforePunctuationIsNotInserted() {
    assertEquals("Hi.. ok", rulesMode("Hi. um. ok"))
  }

  @Test
  fun capitalSkipsLeadingDigit() {
    assertEquals("3 apples", rulesMode("um 3 apples"))
  }

  @Test
  fun newlineIsPreservedAroundFillers() {
    assertEquals("line one.\nLine two", rulesMode("line one.\num line two"))
  }

  @Test
  fun artifactBetweenWordsDoesNotMergeThem() {
    assertEquals("hello there", rulesMode("hello[Music]there"))
  }

  @Test
  fun upperCaseExpansionIsAllowed() {
    assertEquals("SStraße", rulesMode("um ßtraße"))
  }

  @Test
  fun optionsDeserializeFromVectorShape() {
    val o = Json.decodeFromString<PostProcessOptions>(
      """{"removeFillers":true,"replacements":[{"from":"a","to":"b"}]}""",
    )
    assertTrue(o.removeFillers)
    assertEquals(listOf(Replacement("a", "b")), o.replacements)
  }

  @Test
  fun optionsDefaultWhenFieldsAreMissing() {
    assertEquals(PostProcessOptions(), Json.decodeFromString<PostProcessOptions>("{}"))
  }
}
