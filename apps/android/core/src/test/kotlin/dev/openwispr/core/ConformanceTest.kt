// Runs the cross-language conformance vectors in
// `shared/test-vectors/postprocess.json` (also consumed by Rust and TS). The
// file is on the test classpath as `/postprocess.json`.

package dev.openwispr.core

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Named
import org.junit.jupiter.api.Test
import org.junit.jupiter.params.ParameterizedTest
import org.junit.jupiter.params.provider.MethodSource

class ConformanceTest {
  @Serializable
  data class Vectors(val version: Int, val cases: List<Case>)

  @Serializable
  data class Case(
    val name: String,
    val input: String,
    val options: PostProcessOptions,
    val expected: String,
  )

  @ParameterizedTest(name = "{0}")
  @MethodSource("cases")
  fun postprocessVector(case: Case) {
    assertEquals(case.expected, PostProcessor.postprocess(case.input, case.options)) {
      "input: ${case.input}"
    }
  }

  @Test
  fun vectorFileIsSupportedAndLargeEnough() {
    assertEquals(1, vectors.version, "unsupported vector file version")
    assertTrue(vectors.cases.size >= 25) {
      "spec requires at least 25 cases, found ${vectors.cases.size}"
    }
  }

  @Test
  fun caseNamesAreUnique() {
    val names = vectors.cases.map { it.name }
    assertEquals(names.size, names.toSet().size, "duplicate case names in postprocess.json")
  }

  companion object {
    private val vectors: Vectors by lazy {
      val stream = ConformanceTest::class.java.getResourceAsStream("/postprocess.json")
        ?: error("postprocess.json is missing from the test classpath")
      Json.decodeFromString(stream.use { it.readBytes().toString(Charsets.UTF_8) })
    }

    @JvmStatic
    fun cases(): List<Named<Case>> = vectors.cases.map { Named.of(it.name, it) }
  }
}
