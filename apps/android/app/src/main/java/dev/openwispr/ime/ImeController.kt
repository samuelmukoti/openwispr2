// Dictation state machine for the IME. It owns the mic gesture, the recording
// lifecycle, the pipeline call and where the text goes, and nothing else:
//
//   mic down → Recording → (hold release | second tap | max duration | input finished)
//            → Transcribing → commit to the field, or clipboard + toast → Idle
//
// It depends only on the plain Kotlin interfaces below, never on android.*
// classes. DictationImeService adapts InputConnection, EditorInfo and
// ClipboardManager to them, so this class runs in plain JVM unit tests.
//
// Threading: confine every call to one thread (the main thread in the IME) and
// give the controller a scope on that thread's dispatcher. The pipeline and the
// history writer pick their own dispatchers.
//
// Privacy: logs carry lengths, durations and error kinds only. Transcript text
// is never logged.

package dev.openwispr.ime

import dev.openwispr.core.AudioClip
import dev.openwispr.core.PipelineEvent
import dev.openwispr.core.PipelineResult
import dev.openwispr.core.Settings
import java.util.UUID
import java.util.logging.Logger
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

// ---------------------------------------------------------------------------
// Ports (implemented by DictationImeService and the data layer)
// ---------------------------------------------------------------------------

/** The text field dictation goes into (an `InputConnection` in the app). */
interface TextTarget {
  /** Inserts [text] at the cursor. Returns false if the field did not accept it. */
  fun commit(text: String): Boolean

  /** False once the field is gone: input finished, or another field took over. */
  fun isAlive(): Boolean
}

/** Puts text on the system clipboard. Used when the field can't take the text. */
fun interface ClipboardSink {
  fun copy(text: String)
}

/** Microphone capture. */
interface Recorder {
  /**
   * Starts capturing. Returns once the mic is open.
   *
   * @throws RecorderException if the mic can't be opened. Its message is user-facing.
   */
  fun start()

  /**
   * Stops capturing and returns the recording as a 16 kHz mono clip.
   *
   * @throws RecorderException on a capture failure. Its message is user-facing.
   */
  suspend fun stop(): AudioClip

  /** Stops capturing and discards the audio. Safe to call when not recording. */
  fun cancel()
}

/** A [Recorder] failure. [message] is user-facing. */
class RecorderException(message: String, cause: Throwable? = null) : Exception(message, cause)

/** The processing half of a dictation, normally `Pipeline::process` from `:core`. */
fun interface DictationPipeline {
  /** See `Pipeline.process`: provider failures come back as [PipelineResult.Failed]. */
  suspend fun process(clip: AudioClip, settings: Settings): PipelineResult
}

/** Shows a short, non-blocking message. */
fun interface Toaster {
  fun show(message: String)
}

/** Persists finished dictations. Implementations honor the "history disabled" setting. */
fun interface HistoryWriter {
  suspend fun append(entry: HistoryEntry)
}

/** Where the text of a dictation ended up. */
sealed interface InsertOutcome {
  /** Committed into the text field. */
  data object Committed : InsertOutcome

  /** The field couldn't take it, so it was put on the clipboard. [reason] is for history, not logs. */
  data class CopiedOnly(val reason: String) : InsertOutcome
}

/** One finished dictation. Mirrors the Rust core's `HistoryEntry`. */
data class HistoryEntry(
  val id: String,
  /** Unix epoch milliseconds. */
  val timestampMs: Long,
  /** Final inserted text (without the trailing space). */
  val text: String,
  /** Transcript as returned by the STT engine. */
  val rawText: String,
  /** `"local"` or `"cloud"`. */
  val engine: String,
  /** Recording length in milliseconds. */
  val durationMs: Long,
  val outcome: InsertOutcome,
) {
  /** Never prints the transcript. */
  override fun toString(): String =
    "HistoryEntry(id=$id, timestampMs=$timestampMs, text=${text.length} chars, engine=$engine, " +
      "durationMs=$durationMs, outcome=$outcome)"
}

/**
 * The parts of an `EditorInfo` the controller needs, copied as plain ints.
 * The android.text.InputType / EditorInfo constant values are re-declared in
 * the companion, so no android.* class is touched.
 */
data class EditorSnapshot(val inputType: Int, val imeOptions: Int) {
  /**
   * True for the four password class/variation combinations. The variation is
   * read together with the class, because variation values overlap across
   * classes (0x10 is a URI for text but a password for numbers).
   */
  val isPassword: Boolean
    get() {
      val variation = inputType and TYPE_MASK_VARIATION
      return when (inputType and TYPE_MASK_CLASS) {
        TYPE_CLASS_TEXT -> variation == TYPE_TEXT_VARIATION_PASSWORD ||
          variation == TYPE_TEXT_VARIATION_VISIBLE_PASSWORD ||
          variation == TYPE_TEXT_VARIATION_WEB_PASSWORD
        TYPE_CLASS_NUMBER -> variation == TYPE_NUMBER_VARIATION_PASSWORD
        else -> false
      }
    }

  /** Incognito field: dictation works, but no history entry is written. */
  val isIncognito: Boolean
    get() = imeOptions and IME_FLAG_NO_PERSONALIZED_LEARNING != 0

  companion object {
    // android.text.InputType
    const val TYPE_MASK_CLASS: Int = 0x0000000f
    const val TYPE_MASK_VARIATION: Int = 0x00000ff0
    const val TYPE_CLASS_TEXT: Int = 0x00000001
    const val TYPE_CLASS_NUMBER: Int = 0x00000002
    const val TYPE_TEXT_VARIATION_URI: Int = 0x00000010
    const val TYPE_TEXT_VARIATION_PASSWORD: Int = 0x00000080
    const val TYPE_TEXT_VARIATION_VISIBLE_PASSWORD: Int = 0x00000090
    const val TYPE_TEXT_VARIATION_WEB_PASSWORD: Int = 0x000000e0
    const val TYPE_NUMBER_VARIATION_PASSWORD: Int = 0x00000010

    // android.view.inputmethod.EditorInfo
    const val IME_FLAG_NO_PERSONALIZED_LEARNING: Int = 0x01000000
  }
}

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

/** What the IME view shows. */
sealed interface ImeState {
  data object Idle : ImeState

  /**
   * The mic is open. [handsFree] is false while the starting press is held
   * (release after the hold threshold stops), and true after a tap (the next
   * tap stops).
   */
  data class Recording(val handsFree: Boolean) : ImeState

  /** Recording stopped; the pipeline is running. */
  data object Transcribing : ImeState

  /** The last dictation failed. [message] is user-facing. The next mic press starts over. */
  data class Error(val message: String) : ImeState
}

/**
 * Drives one dictation at a time.
 *
 * @param settings read once when a recording starts; that snapshot is used for
 *   the whole dictation.
 * @param scope where state changes and the max-duration timer run. Must use
 *   the dispatcher of the thread that calls the controller.
 * @param clock monotonic milliseconds, used for the tap/hold threshold.
 * @param wallClock epoch milliseconds, used for history timestamps.
 */
class ImeController(
  private val recorder: Recorder,
  private val pipeline: DictationPipeline,
  private val clipboard: ClipboardSink,
  private val toaster: Toaster,
  private val history: HistoryWriter,
  private val settings: () -> Settings,
  private val scope: CoroutineScope,
  private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
  private val wallClock: () -> Long = System::currentTimeMillis,
  private val newId: () -> String = { UUID.randomUUID().toString() },
) {
  private val _state = MutableStateFlow<ImeState>(ImeState.Idle)

  /** Current state, for the IME view. */
  val state: StateFlow<ImeState> = _state.asStateFlow()

  private val _micEnabled = MutableStateFlow(true)

  /** False in password fields: the view disables the mic and shows [PASSWORD_HINT]. */
  val micEnabled: StateFlow<Boolean> = _micEnabled.asStateFlow()

  /** The field that currently has input, if any. */
  private var target: TextTarget? = null
  private var editor: EditorSnapshot? = null

  /** The dictation in progress (Recording or Transcribing). */
  private var session: Session? = null

  /** The mic press in progress, between down and up. */
  private var press: Press? = null

  private var maxDurationJob: Job? = null
  private var processJob: Job? = null

  /**
   * Captured when recording starts, so the text goes to the field it was
   * dictated for, with that field's incognito flag.
   */
  private class Session(val target: TextTarget?, val incognito: Boolean, val settings: Settings) {
    /** Input finished after recording started: the text goes to the clipboard. */
    var detached: Boolean = false
  }

  private class Press(val downAtMs: Long, val startedRecording: Boolean)

  // --- Input lifecycle -----------------------------------------------------

  /**
   * A field got input. [target] is null when there is no connection. A dictation
   * already in progress keeps its own field.
   */
  fun onStartInput(target: TextTarget?, editor: EditorSnapshot?) {
    this.target = target
    this.editor = editor
    _micEnabled.value = editor?.isPassword != true
  }

  /**
   * The field lost input. A recording in progress is stopped and transcribed;
   * its text (and that of a dictation already transcribing) goes to the
   * clipboard with a toast.
   */
  fun onFinishInput() {
    target = null
    editor = null
    _micEnabled.value = true
    press = null
    val current = session ?: return
    current.detached = true
    if (_state.value is ImeState.Recording) stopAndProcess()
  }

  // --- Mic gesture ---------------------------------------------------------

  /**
   * `ACTION_DOWN` on the mic. Starts recording when Idle (or after an Error).
   * In a password field it refuses and shows [PASSWORD_HINT].
   */
  fun onMicDown() {
    when (_state.value) {
      ImeState.Idle, is ImeState.Error -> startRecording()
      is ImeState.Recording -> press = Press(clock(), startedRecording = false)
      ImeState.Transcribing -> Unit
    }
  }

  /**
   * `ACTION_UP` (or `ACTION_CANCEL`) on the mic.
   *
   * - Release of the press that started recording, after [HOLD_THRESHOLD_MS]
   *   or more: a hold, so stop and transcribe.
   * - Release of that press before the threshold: a tap, so keep recording
   *   until the next tap.
   * - Release of a press that began while recording: a tap, so stop and transcribe.
   */
  fun onMicUp() {
    val released = press ?: return
    press = null
    if (_state.value !is ImeState.Recording) return
    if (released.startedRecording && clock() - released.downAtMs < HOLD_THRESHOLD_MS) {
      _state.value = ImeState.Recording(handsFree = true)
      return
    }
    stopAndProcess()
  }

  // --- Pipeline events and teardown -------------------------------------------

  /**
   * Wire as the `Pipeline`'s `onEvent`. Shows notices (e.g. "used local
   * model") as toasts. May be called from any thread.
   */
  fun onPipelineEvent(event: PipelineEvent) {
    if (event is PipelineEvent.Notice) scope.launch { toaster.show(event.message) }
  }

  /** Stops everything. A dictation in progress is discarded. */
  fun release() {
    maxDurationJob?.cancel()
    processJob?.cancel()
    maxDurationJob = null
    processJob = null
    press = null
    if (session != null) recorder.cancel()
    session = null
    _state.value = ImeState.Idle
  }

  // --- Internals -----------------------------------------------------------

  private fun startRecording() {
    press = null
    val field = editor
    if (field?.isPassword == true) {
      logger.info("recording refused in a password field")
      toaster.show(PASSWORD_HINT)
      return
    }
    val snapshot = settings()
    try {
      recorder.start()
    } catch (e: Exception) {
      logger.warning("recorder failed to start (${e.javaClass.simpleName})")
      _state.value = ImeState.Error(userMessage(e, MIC_ERROR_MESSAGE))
      return
    }
    session = Session(target, incognito = field?.isIncognito == true, settings = snapshot)
    press = Press(clock(), startedRecording = true)
    _state.value = ImeState.Recording(handsFree = false)

    val maxMs = snapshot.maxRecordingSeconds.coerceAtLeast(1) * 1000L
    maxDurationJob = scope.launch {
      delay(maxMs)
      logger.info("max recording duration reached ($maxMs ms)")
      maxDurationJob = null
      stopAndProcess()
    }
  }

  private fun stopAndProcess() {
    val current = session ?: return
    if (_state.value !is ImeState.Recording) return
    maxDurationJob?.cancel()
    maxDurationJob = null
    press = null
    _state.value = ImeState.Transcribing
    processJob = scope.launch { process(current) }
  }

  private suspend fun process(current: Session) {
    val result = try {
      val clip = recorder.stop()
      pipeline.process(clip, current.settings)
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      logger.warning("dictation failed (${e.javaClass.simpleName})")
      finish(current, ImeState.Error(userMessage(e, FAILED_MESSAGE)))
      return
    }
    when (result) {
      is PipelineResult.Transcribed -> deliver(current, result)
      PipelineResult.NoSpeech -> {
        toaster.show(NO_SPEECH_MESSAGE)
        finish(current, ImeState.Idle)
      }
      is PipelineResult.Failed -> finish(current, ImeState.Error(result.error.message ?: FAILED_MESSAGE))
    }
  }

  /** Commits to the session's field, or falls back to the clipboard, then writes history. */
  private suspend fun deliver(current: Session, result: PipelineResult.Transcribed) {
    val text = if (current.settings.insertion.appendTrailingSpace) withTrailingSpace(result.text) else result.text
    val field = current.target.takeUnless { current.detached }
    val outcome = if (commitTo(field, text)) {
      InsertOutcome.Committed
    } else {
      val reason = when {
        current.detached -> REASON_INPUT_FINISHED
        field == null -> REASON_NO_FIELD
        else -> REASON_FIELD_REJECTED
      }
      try {
        clipboard.copy(text)
      } catch (e: Exception) {
        logger.warning("clipboard fallback failed (${e.javaClass.simpleName})")
        finish(current, ImeState.Error(INSERT_FAILED_MESSAGE))
        return
      }
      logger.info("text copied to the clipboard ($reason, ${text.length} chars)")
      toaster.show(COPIED_MESSAGE)
      InsertOutcome.CopiedOnly(reason)
    }
    finish(current, ImeState.Idle)

    if (current.incognito) return
    val entry = HistoryEntry(
      id = newId(),
      timestampMs = wallClock(),
      text = result.text,
      rawText = result.rawText,
      engine = result.engine,
      durationMs = result.durationMs,
      outcome = outcome,
    )
    try {
      history.append(entry)
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      logger.warning("history write failed (${e.javaClass.simpleName})")
    }
  }

  private fun commitTo(field: TextTarget?, text: String): Boolean {
    field ?: return false
    return try {
      field.isAlive() && field.commit(text)
    } catch (e: Exception) {
      logger.warning("commit failed (${e.javaClass.simpleName})")
      false
    }
  }

  /** Ends [current] if it is still the active session. */
  private fun finish(current: Session, next: ImeState) {
    if (session !== current) return
    session = null
    processJob = null
    _state.value = next
  }

  companion object {
    /** A press shorter than this is a tap (latch); this long or longer is a hold. */
    const val HOLD_THRESHOLD_MS: Long = 400

    const val PASSWORD_HINT: String = "Dictation is off in password fields."
    const val COPIED_MESSAGE: String = "Couldn't type into the field. The text was copied to the clipboard."
    const val NO_SPEECH_MESSAGE: String = "Didn't catch that. No speech was detected."
    const val MIC_ERROR_MESSAGE: String = "Couldn't start the microphone."
    const val FAILED_MESSAGE: String = "Dictation failed. Try again."
    const val INSERT_FAILED_MESSAGE: String = "Couldn't insert or copy the text."

    /** [InsertOutcome.CopiedOnly] reasons. */
    const val REASON_INPUT_FINISHED: String = "the text field closed before the text was ready"
    const val REASON_NO_FIELD: String = "no text field had input"
    const val REASON_FIELD_REJECTED: String = "the text field didn't accept the text"

    private val logger: Logger = Logger.getLogger(ImeController::class.java.name)

    /** Appends a space unless [text] is empty or already ends with whitespace (Rust `insert.rs`). */
    fun withTrailingSpace(text: String): String =
      if (text.isEmpty() || text.last().isWhitespace()) text else "$text "

    private fun userMessage(e: Exception, fallback: String): String =
      (e as? RecorderException)?.message?.takeUnless { it.isBlank() } ?: fallback
  }
}
