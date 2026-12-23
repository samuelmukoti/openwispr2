package dev.openwispr.ime

import dev.openwispr.core.AudioClip
import dev.openwispr.core.AudioDsp
import dev.openwispr.core.CleanupMode
import dev.openwispr.core.CleanupSettings
import dev.openwispr.core.InsertionSettings
import dev.openwispr.core.Pipeline
import dev.openwispr.core.Settings
import dev.openwispr.core.SttException
import dev.openwispr.core.TranscribeOptions
import dev.openwispr.core.Transcriber
import dev.openwispr.ime.EditorSnapshot.Companion.IME_FLAG_NO_PERSONALIZED_LEARNING
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_CLASS_NUMBER
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_CLASS_TEXT
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_NUMBER_VARIATION_PASSWORD
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_TEXT_VARIATION_PASSWORD
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_TEXT_VARIATION_URI
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
import dev.openwispr.ime.EditorSnapshot.Companion.TYPE_TEXT_VARIATION_WEB_PASSWORD
import kotlin.math.PI
import kotlin.math.sin
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.params.ParameterizedTest
import org.junit.jupiter.params.provider.ValueSource

/**
 * ImeController on virtual time, with fake Recorder, Transcriber, TextTarget,
 * ClipboardSink, Toaster and HistoryWriter, and the real :core Pipeline. No
 * android.* classes and no Robolectric.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ImeControllerTest {
  private companion object {
    const val RATE = AudioDsp.SAMPLE_RATE
    const val TRANSCRIPT = "Hello world."

    /** [TRANSCRIPT] as committed: raw cleanup plus the trailing space. */
    const val COMMITTED = "Hello world. "

    /** Virtual time the fake transcriber takes. */
    const val STT_MS = 1_000L

    const val NOW_EPOCH_MS = 1_766_000_000_000L

    /** Raw cleanup keeps the transcript as is, so the expected text is obvious. */
    val SETTINGS = Settings(maxRecordingSeconds = 10, cleanup = CleanupSettings(mode = CleanupMode.RAW))

    fun silence(ms: Int) = FloatArray(RATE * ms / 1000)

    fun tone(ms: Int) = FloatArray(RATE * ms / 1000) { 0.3f * sin(2 * PI * 440 * it / RATE).toFloat() }

    val SPEECH = AudioClip(silence(300) + tone(1000) + silence(300))

    val PLAIN_TEXT = EditorSnapshot(inputType = TYPE_CLASS_TEXT, imeOptions = 0)

    /** TYPE_TEXT_FLAG_NO_SUGGESTIONS: a flag bit outside the class/variation masks. */
    const val TYPE_TEXT_FLAG_NO_SUGGESTIONS = 0x00080000
  }

  // --- Fakes ---------------------------------------------------------------

  private class FakeRecorder(
    var clip: AudioClip = SPEECH,
    var startError: Exception? = null,
  ) : Recorder {
    var starts = 0
    var stops = 0
    var cancels = 0

    override fun start() {
      startError?.let { throw it }
      starts++
    }

    override suspend fun stop(): AudioClip {
      stops++
      return clip
    }

    override fun cancel() {
      cancels++
    }
  }

  private class FakeTranscriber(
    private val reply: String = TRANSCRIPT,
    private val error: SttException? = null,
  ) : Transcriber {
    var calls = 0

    override suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String {
      calls++
      delay(STT_MS)
      error?.let { throw it }
      return reply
    }
  }

  private class FakeTarget(var alive: Boolean = true, var accepts: Boolean = true) : TextTarget {
    val committed = mutableListOf<String>()

    override fun commit(text: String): Boolean {
      if (!accepts) return false
      committed += text
      return true
    }

    override fun isAlive(): Boolean = alive
  }

  private class Harness(
    scope: TestScope,
    val stt: FakeTranscriber = FakeTranscriber(),
    localFallback: FakeTranscriber? = null,
    var settings: Settings = SETTINGS,
  ) {
    val recorder = FakeRecorder()
    val clipboard = mutableListOf<String>()
    val toasts = mutableListOf<String>()
    val history = mutableListOf<HistoryEntry>()

    private val pipeline = Pipeline(
      transcriber = stt,
      localFallback = localFallback,
      dispatcher = StandardTestDispatcher(scope.testScheduler),
      onEvent = { controller.onPipelineEvent(it) },
    )

    val controller: ImeController = ImeController(
      recorder = recorder,
      pipeline = DictationPipeline { clip, s -> pipeline.process(clip, s) },
      clipboard = ClipboardSink { clipboard += it },
      toaster = Toaster { toasts += it },
      history = HistoryWriter { history += it },
      settings = { settings },
      // Not backgroundScope: advanceUntilIdle() doesn't run background work.
      scope = CoroutineScope(StandardTestDispatcher(scope.testScheduler)),
      clock = { scope.testScheduler.currentTime },
      wallClock = { NOW_EPOCH_MS },
      newId = { "entry-${history.size + 1}" },
    )

    val state: ImeState
      get() = controller.state.value

    /** A field with input. */
    fun focus(target: TextTarget? = FakeTarget(), editor: EditorSnapshot? = PLAIN_TEXT): TextTarget? {
      controller.onStartInput(target, editor)
      return target
    }
  }

  /** Mic down, [ms] of virtual time, mic up. */
  private fun TestScope.press(h: Harness, ms: Long) {
    h.controller.onMicDown()
    advanceTimeBy(ms)
    runCurrent()
    h.controller.onMicUp()
  }

  // --- Commit on success -----------------------------------------------------

  @Test
  fun `hold commits the transcript to the field and writes history`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    h.controller.onMicDown()
    assertEquals(ImeState.Recording(handsFree = false), h.state)
    advanceTimeBy(800)
    h.controller.onMicUp()
    assertEquals(ImeState.Transcribing, h.state)

    advanceUntilIdle()
    assertEquals(ImeState.Idle, h.state)
    assertEquals(listOf(COMMITTED), target.committed)
    assertEquals(emptyList<String>(), h.clipboard)
    assertEquals(emptyList<String>(), h.toasts)
    assertEquals(1, h.recorder.stops)
    assertEquals(
      listOf(
        HistoryEntry(
          id = "entry-1",
          timestampMs = NOW_EPOCH_MS,
          text = TRANSCRIPT,
          rawText = TRANSCRIPT,
          engine = Pipeline.ENGINE_LOCAL,
          durationMs = SPEECH.durationMs,
          outcome = InsertOutcome.Committed,
        ),
      ),
      h.history,
    )
  }

  @Test
  fun `no trailing space when the setting is off`() = runTest {
    val h = Harness(this, settings = SETTINGS.copy(insertion = InsertionSettings(appendTrailingSpace = false)))
    val target = h.focus() as FakeTarget

    press(h, 500)
    advanceUntilIdle()
    assertEquals(listOf(TRANSCRIPT), target.committed)
  }

  // --- Tap vs hold timing --------------------------------------------------

  @Test
  fun `a press shorter than 400 ms is a tap and keeps recording until the next tap`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, ImeController.HOLD_THRESHOLD_MS - 1)
    assertEquals(ImeState.Recording(handsFree = true), h.state)
    assertEquals(0, h.recorder.stops)

    advanceTimeBy(5_000)
    assertEquals(ImeState.Recording(handsFree = true), h.state)

    press(h, 50)
    assertEquals(ImeState.Transcribing, h.state)
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), target.committed)
    assertEquals(1, h.recorder.starts)
    assertEquals(1, h.recorder.stops)
  }

  @Test
  fun `a press of exactly 400 ms is a hold and stops`() = runTest {
    val h = Harness(this)
    h.focus()

    press(h, ImeController.HOLD_THRESHOLD_MS)
    assertEquals(ImeState.Transcribing, h.state)
    runCurrent()
    assertEquals(1, h.recorder.stops)
  }

  @Test
  fun `a long second press while hands-free also stops on release`() = runTest {
    val h = Harness(this)
    h.focus()

    press(h, 100)
    h.controller.onMicDown()
    assertEquals(ImeState.Recording(handsFree = true), h.state)
    advanceTimeBy(2_000)
    h.controller.onMicUp()
    assertEquals(ImeState.Transcribing, h.state)
  }

  @Test
  fun `mic presses while transcribing are ignored`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 500)
    advanceTimeBy(STT_MS / 4)
    // A tap and a hold, both ending before the transcriber replies.
    press(h, 50)
    press(h, ImeController.HOLD_THRESHOLD_MS + 50)
    assertEquals(ImeState.Transcribing, h.state)

    advanceUntilIdle()
    assertEquals(1, h.recorder.starts)
    assertEquals(listOf(COMMITTED), target.committed)
    assertEquals(ImeState.Idle, h.state)
  }

  @Test
  fun `recording stops at the max duration`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 100)
    advanceTimeBy(SETTINGS.maxRecordingSeconds * 1000L - 200)
    runCurrent()
    assertEquals(ImeState.Recording(handsFree = true), h.state)
    advanceTimeBy(200)
    runCurrent()
    assertEquals(ImeState.Transcribing, h.state)

    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), target.committed)
  }

  // --- Password refusal ----------------------------------------------------

  @ParameterizedTest
  @ValueSource(
    ints = [
      TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_PASSWORD,
      TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_VISIBLE_PASSWORD,
      TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_WEB_PASSWORD,
      TYPE_CLASS_NUMBER or TYPE_NUMBER_VARIATION_PASSWORD,
      TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_PASSWORD or TYPE_TEXT_FLAG_NO_SUGGESTIONS,
    ],
  )
  fun `password fields refuse to record`(inputType: Int) = runTest {
    val h = Harness(this)
    h.focus(editor = EditorSnapshot(inputType, imeOptions = 0))
    assertFalse(h.controller.micEnabled.value)

    press(h, 800)
    assertEquals(ImeState.Idle, h.state)
    assertEquals(0, h.recorder.starts)
    assertEquals(listOf(ImeController.PASSWORD_HINT), h.toasts)
  }

  @ParameterizedTest
  @ValueSource(
    ints = [
      TYPE_CLASS_TEXT,
      // 0x10 is a password variation only in the number class.
      TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_URI,
      // 0x80 is a password variation only in the text class.
      TYPE_CLASS_NUMBER or TYPE_TEXT_VARIATION_PASSWORD,
      TYPE_CLASS_NUMBER,
      // TYPE_CLASS_PHONE with a text-password-looking variation.
      0x00000003 or TYPE_TEXT_VARIATION_PASSWORD,
      0,
    ],
  )
  fun `other fields record`(inputType: Int) = runTest {
    val h = Harness(this)
    h.focus(editor = EditorSnapshot(inputType, imeOptions = 0))
    assertTrue(h.controller.micEnabled.value)

    h.controller.onMicDown()
    assertEquals(ImeState.Recording(handsFree = false), h.state)
    assertEquals(1, h.recorder.starts)
  }

  @Test
  fun `leaving a password field re-enables the mic`() = runTest {
    val h = Harness(this)
    h.focus(editor = EditorSnapshot(TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_PASSWORD, imeOptions = 0))
    assertFalse(h.controller.micEnabled.value)

    h.controller.onFinishInput()
    h.focus()
    assertTrue(h.controller.micEnabled.value)
  }

  // --- Clipboard fallback --------------------------------------------------

  @Test
  fun `input finishing during transcription sends the text to the clipboard`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 500)
    advanceTimeBy(STT_MS / 2)
    assertEquals(ImeState.Transcribing, h.state)
    h.controller.onFinishInput()
    // A new field getting input doesn't receive the old dictation either.
    val next = h.focus() as FakeTarget

    advanceUntilIdle()
    assertEquals(ImeState.Idle, h.state)
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(emptyList<String>(), next.committed)
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(listOf(ImeController.COPIED_MESSAGE), h.toasts)
    assertEquals(
      listOf(InsertOutcome.CopiedOnly(ImeController.REASON_INPUT_FINISHED)),
      h.history.map { it.outcome },
    )
  }

  @Test
  fun `input finishing while recording stops and sends the text to the clipboard`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 100)
    advanceTimeBy(1_000)
    h.controller.onFinishInput()
    assertEquals(ImeState.Transcribing, h.state)
    runCurrent()
    assertEquals(1, h.recorder.stops)

    advanceUntilIdle()
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(listOf(ImeController.COPIED_MESSAGE), h.toasts)
  }

  @Test
  fun `a null target sends the text to the clipboard`() = runTest {
    val h = Harness(this)
    h.focus(target = null)

    press(h, 500)
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(listOf(ImeController.COPIED_MESSAGE), h.toasts)
    assertEquals(listOf(InsertOutcome.CopiedOnly(ImeController.REASON_NO_FIELD)), h.history.map { it.outcome })
  }

  @Test
  fun `a dead target sends the text to the clipboard`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 500)
    target.alive = false
    advanceUntilIdle()
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(listOf(ImeController.COPIED_MESSAGE), h.toasts)
    assertEquals(
      listOf(InsertOutcome.CopiedOnly(ImeController.REASON_FIELD_REJECTED)),
      h.history.map { it.outcome },
    )
  }

  @Test
  fun `a target that rejects the commit sends the text to the clipboard`() = runTest {
    val h = Harness(this)
    h.focus(target = FakeTarget(accepts = false))

    press(h, 500)
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(ImeState.Idle, h.state)
  }

  // --- History -------------------------------------------------------------

  @Test
  fun `incognito fields commit the text but write no history`() = runTest {
    val h = Harness(this)
    val target = h.focus(editor = EditorSnapshot(TYPE_CLASS_TEXT, IME_FLAG_NO_PERSONALIZED_LEARNING)) as FakeTarget

    press(h, 500)
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), target.committed)
    assertEquals(emptyList<HistoryEntry>(), h.history)
  }

  @Test
  fun `incognito clipboard fallback writes no history either`() = runTest {
    val h = Harness(this)
    h.focus(editor = EditorSnapshot(TYPE_CLASS_TEXT, IME_FLAG_NO_PERSONALIZED_LEARNING))

    press(h, 500)
    h.controller.onFinishInput()
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), h.clipboard)
    assertEquals(emptyList<HistoryEntry>(), h.history)
  }

  @Test
  fun `the local fallback notice is toasted and recorded as the engine`() = runTest {
    val h = Harness(
      this,
      stt = FakeTranscriber(error = SttException.Network()),
      localFallback = FakeTranscriber(),
    )
    val target = h.focus() as FakeTarget

    press(h, 500)
    advanceUntilIdle()
    assertEquals(listOf(COMMITTED), target.committed)
    assertEquals(listOf(Pipeline.LOCAL_FALLBACK_MESSAGE), h.toasts)
    assertEquals(listOf(Pipeline.ENGINE_LOCAL), h.history.map { it.engine })
  }

  // --- No speech and errors ------------------------------------------------

  @Test
  fun `silence skips transcription and toasts`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget
    h.recorder.clip = AudioClip(silence(2_000))

    press(h, 500)
    advanceUntilIdle()
    assertEquals(0, h.stt.calls)
    assertEquals(ImeState.Idle, h.state)
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(listOf(ImeController.NO_SPEECH_MESSAGE), h.toasts)
    assertEquals(emptyList<HistoryEntry>(), h.history)
  }

  @Test
  fun `a transcription failure shows the error and the next press starts over`() = runTest {
    val error = SttException.Unauthorized()
    val h = Harness(this, stt = FakeTranscriber(error = error))
    val target = h.focus() as FakeTarget

    press(h, 500)
    advanceUntilIdle()
    assertEquals(ImeState.Error(error.message!!), h.state)
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(emptyList<String>(), h.clipboard)

    h.controller.onMicDown()
    assertEquals(ImeState.Recording(handsFree = false), h.state)
    assertEquals(2, h.recorder.starts)
  }

  @Test
  fun `a mic that fails to open shows the recorder's message`() = runTest {
    val h = Harness(this)
    h.focus()
    h.recorder.startError = RecorderException("The microphone is in use by another app.")

    press(h, 500)
    assertEquals(ImeState.Error("The microphone is in use by another app."), h.state)
    assertEquals(0, h.recorder.stops)
  }

  @Test
  fun `an unexpected recorder failure shows a generic message`() = runTest {
    val h = Harness(this)
    h.focus()
    h.recorder.startError = IllegalStateException("AudioRecord init failed")

    h.controller.onMicDown()
    assertEquals(ImeState.Error(ImeController.MIC_ERROR_MESSAGE), h.state)
  }

  @Test
  fun `release discards the dictation in progress`() = runTest {
    val h = Harness(this)
    val target = h.focus() as FakeTarget

    press(h, 100)
    h.controller.release()
    assertEquals(ImeState.Idle, h.state)
    assertEquals(1, h.recorder.cancels)

    advanceUntilIdle()
    assertEquals(0, h.recorder.stops)
    assertEquals(emptyList<String>(), target.committed)
    assertEquals(emptyList<String>(), h.clipboard)
  }

  @Test
  fun `withTrailingSpace leaves whitespace endings alone`() {
    assertEquals("a ", ImeController.withTrailingSpace("a"))
    assertEquals("a ", ImeController.withTrailingSpace("a "))
    assertEquals("a\n", ImeController.withTrailingSpace("a\n"))
    assertEquals("", ImeController.withTrailingSpace(""))
  }
}
