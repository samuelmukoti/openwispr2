package dev.openwispr.core

import java.io.IOException
import kotlin.math.PI
import kotlin.math.sin
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/**
 * Pipeline tests on virtual time (`runTest`). Mirrors
 * `crates/openwispr-core/tests/pipeline.rs`, minus recording, insertion and
 * history, which live in `:app`.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PipelineTest {
  private companion object {
    const val RATE = AudioDsp.SAMPLE_RATE
    const val RAW = "um so I think, uh, we should ship open whisper today"

    /** [RAW] after rules post-processing and the dictionary. */
    const val RULES = "So I think we should ship OpenWispr today"

    fun silence(ms: Int) = FloatArray(RATE * ms / 1000)

    fun tone(ms: Int) = FloatArray(RATE * ms / 1000) { 0.3f * sin(2 * PI * 440 * it / RATE).toFloat() }

    /** 500 ms silence, [speechMs] of tone, 500 ms silence. */
    fun clipWithSpeech(speechMs: Int = 1000) = AudioClip(silence(500) + tone(speechMs) + silence(500))

    fun settings(mode: CleanupMode) = Settings(
      cleanup = CleanupSettings(mode = mode, timeoutMs = 4000),
      dictionary = DictionarySettings(
        vocabulary = listOf("OpenWispr"),
        replacements = listOf(Replacement("open whisper", "OpenWispr")),
      ),
    )
  }

  /** Replies with [reply] (or throws [error]) after [delayMs] of virtual time. */
  private class FakeTranscriber(
    private val reply: String = RAW,
    private val error: SttException? = null,
    private val delayMs: Long = 0,
  ) : Transcriber {
    val clipLengths = mutableListOf<Int>()
    val options = mutableListOf<TranscribeOptions>()

    override suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String {
      clipLengths += clip.samples.size
      this.options += options
      delay(delayMs)
      error?.let { throw it }
      return reply
    }
  }

  /** Replies with [reply] (or throws [error]) after [delayMs] of virtual time. */
  private class FakeCleaner(
    private val reply: String = "",
    private val error: Exception? = null,
    private val delayMs: Long = 0,
  ) : Cleaner {
    val inputs = mutableListOf<String>()
    val contexts = mutableListOf<CleanupContext>()

    override suspend fun clean(text: String, context: CleanupContext): String {
      inputs += text
      contexts += context
      delay(delayMs)
      error?.let { throw it }
      return reply
    }
  }

  private class Harness(
    val stt: FakeTranscriber = FakeTranscriber(),
    val local: FakeTranscriber? = null,
    val cleaner: FakeCleaner? = null,
  ) {
    val events = mutableListOf<PipelineEvent>()

    fun pipeline(dispatcher: CoroutineDispatcher) =
      Pipeline(stt, local, cleaner, dispatcher) { events += it }

    val notices: List<NoticeKind>
      get() = events.filterIsInstance<PipelineEvent.Notice>().map { it.kind }
  }

  private suspend fun TestScope.process(
    harness: Harness,
    settings: Settings,
    clip: AudioClip = clipWithSpeech(),
  ): PipelineResult = harness.pipeline(StandardTestDispatcher(testScheduler)).process(clip, settings)

  private fun assertTranscribed(result: PipelineResult, text: String): PipelineResult.Transcribed {
    val transcribed = assertInstanceOf(PipelineResult.Transcribed::class.java, result)
    assertEquals(text, transcribed.text)
    return transcribed
  }

  // --- happy path and modes ---------------------------------------------------

  @Test
  fun llmHappyPathEventsTextAndTrimmedClip() = runTest {
    val h = Harness(
      stt = FakeTranscriber(delayMs = 700),
      cleaner = FakeCleaner("So I think we should ship open whisper today."),
    )

    val result = process(h, settings(CleanupMode.LLM))

    val transcribed = assertTranscribed(result, "So I think we should ship OpenWispr today.")
    assertEquals(RAW, transcribed.rawText)
    assertEquals(Pipeline.ENGINE_LOCAL, transcribed.engine)
    assertEquals(2000, transcribed.durationMs)
    assertEquals(listOf(PipelineEvent.Transcribing, PipelineEvent.Cleaning), h.events)
    // Postprocessed (fillers, capitalization, dictionary) before the cleaner sees it.
    assertEquals(listOf(RULES), h.cleaner!!.inputs)
    assertEquals(listOf(CleanupContext(listOf("OpenWispr"))), h.cleaner.contexts)
    // STT got the trimmed clip (1 s speech + 200 ms padding each side) and the vocabulary prompt.
    val len = h.stt.clipLengths.single()
    assertTrue(len in 1400 * 16..1430 * 16, "trimmed len $len")
    assertEquals(TranscribeOptions(language = "en", prompt = "OpenWispr"), h.stt.options.single())
    assertEquals(700, currentTime)
  }

  @Test
  fun rulesModeSkipsTheCleaner() = runTest {
    val h = Harness(cleaner = FakeCleaner("something else entirely"))

    assertTranscribed(process(h, settings(CleanupMode.RULES)), RULES)

    assertTrue(h.cleaner!!.inputs.isEmpty())
    assertEquals(listOf(PipelineEvent.Transcribing), h.events)
  }

  @Test
  fun rawModeKeepsFillersButAppliesDictionary() = runTest {
    assertTranscribed(
      process(Harness(), settings(CleanupMode.RAW)),
      "um so I think, uh, we should ship OpenWispr today",
    )
  }

  @Test
  fun llmModeWithoutCleanerUsesRulesText() = runTest {
    val h = Harness()

    assertTranscribed(process(h, settings(CleanupMode.LLM)), RULES)

    assertEquals(listOf(PipelineEvent.Transcribing), h.events)
  }

  @Test
  fun autoLanguageIsOmittedFromTranscribeOptions() = runTest {
    val h = Harness()
    val base = settings(CleanupMode.RULES)

    process(h, base.copy(stt = base.stt.copy(language = "auto"), dictionary = DictionarySettings()))

    assertEquals(TranscribeOptions(language = null, prompt = null), h.stt.options.single())
  }

  // --- cleanup timeout, guard and fallback ---------------------------------------

  @Test
  fun cleanupTimeoutFallsBackToRulesTextWithinBudget() = runTest {
    val h = Harness(cleaner = FakeCleaner("So I think we should ship OpenWispr today.", delayMs = 30_000))

    val result = process(h, settings(CleanupMode.LLM))

    assertTranscribed(result, RULES)
    // Virtual time: the timeout fired at exactly 4000 ms (budget: timeout + 100 ms).
    assertTrue(currentTime in 4000..4100, "finished after $currentTime ms")
    assertEquals(listOf(NoticeKind.CLEANUP_FALLBACK), h.notices)
    val notice = h.events.filterIsInstance<PipelineEvent.Notice>().single()
    assertEquals(CleanupException.Timeout().message, notice.message)
    assertFalse(h.events.any { it is PipelineEvent.Failed })
  }

  @Test
  fun cleanupTimeoutComesFromSettings() = runTest {
    val h = Harness(cleaner = FakeCleaner("So I think we should ship OpenWispr today.", delayMs = 30_000))
    val base = settings(CleanupMode.LLM)

    process(h, base.copy(cleanup = base.cleanup.copy(timeoutMs = 1500)))

    assertEquals(1500, currentTime)
  }

  @Test
  fun cleanerJustUnderTheTimeoutIsUsed() = runTest {
    val h = Harness(cleaner = FakeCleaner("So, I think we should ship OpenWispr today.", delayMs = 3999))

    assertTranscribed(process(h, settings(CleanupMode.LLM)), "So, I think we should ship OpenWispr today.")
    assertTrue(h.notices.isEmpty())
  }

  @Test
  fun guardRejectionsFallBackToRulesText() = runTest {
    val longAnswer = "Sure! Here is a detailed plan for shipping OpenWispr today, " +
      "including testing, packaging, release notes and a launch announcement."
    val cases = listOf(
      "long answer" to FakeCleaner(longAnswer),
      "empty" to FakeCleaner("   "),
      "echoed tags" to FakeCleaner("<transcript>So I think</transcript>"),
    )
    for ((name, cleaner) in cases) {
      val h = Harness(cleaner = cleaner)

      assertEquals(RULES, assertInstanceOf(PipelineResult.Transcribed::class.java, process(h, settings(CleanupMode.LLM))).text, name)

      val notice = h.events.filterIsInstance<PipelineEvent.Notice>().single()
      assertEquals(NoticeKind.CLEANUP_FALLBACK, notice.kind, name)
      assertEquals(CleanupException.Rejected().message, notice.message, name)
      assertFalse(h.events.any { it is PipelineEvent.Failed }, name)
    }
  }

  @Test
  fun cleanerErrorsFallBackToRulesTextWithTheirMessage() = runTest {
    val cases = listOf(
      CleanupException.Truncated() to CleanupException.Truncated().message,
      CleanupException.RateLimited() to CleanupException.RateLimited().message,
      IOException("connection reset") to CleanupException.Network().message,
      IllegalStateException("bug") to CleanupException.InvalidResponse().message,
    )
    for ((error, message) in cases) {
      val h = Harness(cleaner = FakeCleaner(error = error))

      assertTranscribed(process(h, settings(CleanupMode.LLM)), RULES)

      assertEquals(
        listOf(PipelineEvent.Transcribing, PipelineEvent.Cleaning, PipelineEvent.Notice(NoticeKind.CLEANUP_FALLBACK, message!!)),
        h.events,
      )
    }
  }

  @Test
  fun validCleanupHasDictionaryReapplied() = runTest {
    // The LLM fixes punctuation but spells the product name its own way.
    val h = Harness(cleaner = FakeCleaner("  So, I think we should ship Open Whisper today! "))

    assertTranscribed(process(h, settings(CleanupMode.LLM)), "So, I think we should ship OpenWispr today!")

    assertTrue(h.notices.isEmpty())
  }

  @Test
  fun cancellationDuringCleanupPropagates() = runTest {
    val h = Harness(cleaner = FakeCleaner("So I think we should ship OpenWispr today.", delayMs = 30_000))
    var result: PipelineResult? = null
    val job = launch { result = process(h, settings(CleanupMode.LLM)) }

    advanceTimeBy(1000)
    runCurrent()
    assertEquals(PipelineEvent.Cleaning, h.events.last())
    job.cancel()
    job.join()

    assertTrue(job.isCancelled)
    assertNull(result)
    assertTrue(h.notices.isEmpty())
  }

  // --- no speech -------------------------------------------------------------------

  @Test
  fun silenceIsNoSpeechAndSkipsTranscription() = runTest {
    for (clip in listOf(AudioClip(silence(2000)), AudioClip(FloatArray(0)), clipWithSpeech(speechMs = 200))) {
      val h = Harness()

      assertEquals(PipelineResult.NoSpeech, process(h, settings(CleanupMode.LLM), clip))

      assertTrue(h.stt.clipLengths.isEmpty(), "STT must be skipped for $clip")
      assertEquals(listOf(PipelineEvent.NoSpeech), h.events)
    }
  }

  @Test
  fun transcriberNoSpeechIsNoSpeech() = runTest {
    val h = Harness(stt = FakeTranscriber(error = SttException.NoSpeech()))

    assertEquals(PipelineResult.NoSpeech, process(h, settings(CleanupMode.RULES)))

    assertEquals(listOf(PipelineEvent.Transcribing, PipelineEvent.NoSpeech), h.events)
  }

  @Test
  fun artifactOnlyTranscriptIsNoSpeech() = runTest {
    for (mode in CleanupMode.entries) {
      val h = Harness(stt = FakeTranscriber("[BLANK_AUDIO]"), cleaner = FakeCleaner("Hallucinated text."))

      assertEquals(PipelineResult.NoSpeech, process(h, settings(mode)), "$mode")

      assertTrue(h.cleaner!!.inputs.isEmpty(), "$mode")
      assertEquals(PipelineEvent.NoSpeech, h.events.last(), "$mode")
    }
  }

  // --- STT failure and local fallback ---------------------------------------------

  @Test
  fun cloudFailureFallsBackToLocalWithNotice() = runTest {
    val h = Harness(
      stt = FakeTranscriber(error = SttException.Network()),
      local = FakeTranscriber("local text"),
    )
    val base = settings(CleanupMode.RULES)

    val result = process(h, base.copy(stt = base.stt.copy(engine = SttEngine.CLOUD)))

    // Rules mode only capitalizes where a removed filler started a sentence.
    val transcribed = assertTranscribed(result, "local text")
    assertEquals(Pipeline.ENGINE_LOCAL, transcribed.engine)
    assertEquals(
      listOf(
        PipelineEvent.Transcribing,
        PipelineEvent.Notice(NoticeKind.LOCAL_FALLBACK, Pipeline.LOCAL_FALLBACK_MESSAGE),
      ),
      h.events,
    )
    assertEquals(1, h.local!!.clipLengths.size)
  }

  @Test
  fun successfulCloudTranscriptionReportsCloudEngine() = runTest {
    val h = Harness(local = FakeTranscriber("local text"))
    val base = settings(CleanupMode.RULES)

    val result = process(h, base.copy(stt = base.stt.copy(engine = SttEngine.CLOUD)))

    assertEquals(Pipeline.ENGINE_CLOUD, assertTranscribed(result, RULES).engine)
    assertTrue(h.local!!.clipLengths.isEmpty())
  }

  @Test
  fun sttFailureWithoutFallbackFails() = runTest {
    val error = SttException.Unauthorized()
    val h = Harness(stt = FakeTranscriber(error = error), cleaner = FakeCleaner("x"))

    val result = process(h, settings(CleanupMode.LLM))

    assertEquals(error, assertInstanceOf(PipelineResult.Failed::class.java, result).error)
    assertEquals(listOf(PipelineEvent.Transcribing, PipelineEvent.Failed(error.message!!)), h.events)
    assertTrue(h.cleaner!!.inputs.isEmpty())
  }

  @Test
  fun bothEnginesFailingReportsThePrimaryError() = runTest {
    val primary = SttException.RateLimited()
    val h = Harness(
      stt = FakeTranscriber(error = primary),
      local = FakeTranscriber(error = SttException.ModelNotInstalled()),
    )

    val result = process(h, settings(CleanupMode.RULES))

    assertEquals(primary, assertInstanceOf(PipelineResult.Failed::class.java, result).error)
    assertEquals(PipelineEvent.Failed(primary.message!!), h.events.last())
    assertTrue(h.notices.isEmpty())
  }

  @Test
  fun localFallbackNoSpeechIsNoSpeech() = runTest {
    val h = Harness(
      stt = FakeTranscriber(error = SttException.Timeout()),
      local = FakeTranscriber(error = SttException.NoSpeech()),
    )

    assertEquals(PipelineResult.NoSpeech, process(h, settings(CleanupMode.RULES)))
    assertEquals(PipelineEvent.NoSpeech, h.events.last())
  }
}
