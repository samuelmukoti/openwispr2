// Dictation orchestrator for Android. Port of the processing half of
// `crates/openwispr-core/src/pipeline.rs`:
//
//   trim → min-duration gate → transcribe (cloud → local fallback)
//        → postprocess → cleanup (raw | rules | llm with timeout + guard)
//        → re-apply dictionary
//
// Recording, insertion and history stay in `:app` (ImeController, behind its
// own TextTarget/HistoryWriter interfaces): `process` returns the text and
// `:app` decides where it goes. Progress is reported as `PipelineEvent`s
// through a callback.
//
// Privacy: logs carry lengths, durations and error kinds only. Transcript text
// is never logged.

package dev.openwispr.core

import java.io.IOException
import java.util.logging.Logger
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** Progress of one dictation, emitted through [Pipeline]'s `onEvent`. */
sealed interface PipelineEvent {
  /** Speech passed the gate and STT started. */
  data object Transcribing : PipelineEvent

  /** Only emitted in `llm` cleanup mode, while the cleaner runs. */
  data object Cleaning : PipelineEvent

  /** Too little speech, or an empty transcript. STT is skipped when the audio gate catches it. */
  data object NoSpeech : PipelineEvent

  /** Transcription failed. [message] is user-facing. */
  data class Failed(val message: String) : PipelineEvent

  /** Non-fatal information, e.g. a fallback was used. [message] is user-facing. */
  data class Notice(val kind: NoticeKind, val message: String) : PipelineEvent
}

enum class NoticeKind {
  /** Cloud STT failed and the local model produced the transcript. */
  LOCAL_FALLBACK,

  /** LLM cleanup timed out, failed or was rejected; the rules text was used. */
  CLEANUP_FALLBACK,
}

/** End of one [Pipeline.process] call. */
sealed interface PipelineResult {
  /** Text ready to insert, plus what `:app` needs for the history entry. */
  data class Transcribed(
    /** Final text: post-processed, cleaned up and with the dictionary applied. */
    val text: String,
    /** Transcript as returned by the STT engine. */
    val rawText: String,
    /** [Pipeline.ENGINE_LOCAL] or [Pipeline.ENGINE_CLOUD]: the engine that actually produced [rawText]. */
    val engine: String,
    /** Length of the recording, before trimming. */
    val durationMs: Long,
  ) : PipelineResult

  /** Nothing to insert. A [PipelineEvent.NoSpeech] was emitted. */
  data object NoSpeech : PipelineResult

  /** Transcription failed. A [PipelineEvent.Failed] with the same message was emitted. */
  data class Failed(val error: SttException) : PipelineResult
}

/**
 * Runs the processing half of a dictation.
 *
 * @param transcriber the engine selected in settings.
 * @param localFallback local engine used when [transcriber] (cloud) fails.
 *   Only pass it when a local model is installed.
 * @param cleaner used in [CleanupMode.LLM]. Without one, `llm` mode uses the rules text.
 * @param dispatcher where the work runs. The trim and post-processing steps
 *   are CPU-bound, so the default is [Dispatchers.Default].
 * @param onEvent receives every [PipelineEvent] on [dispatcher]. Must not block.
 */
class Pipeline(
  private val transcriber: Transcriber,
  private val localFallback: Transcriber? = null,
  private val cleaner: Cleaner? = null,
  private val dispatcher: CoroutineDispatcher = Dispatchers.Default,
  private val onEvent: (PipelineEvent) -> Unit = {},
) {
  /**
   * Runs trim → gate → STT → postprocess → cleanup → dictionary on a 16 kHz
   * mono [clip].
   *
   * Never throws for a provider failure: STT errors become
   * [PipelineResult.Failed], and every cleanup problem falls back to the rules
   * text. Cancellation propagates.
   */
  suspend fun process(clip: AudioClip, settings: Settings): PipelineResult =
    withContext(dispatcher) { runSteps(clip, settings) }

  private suspend fun runSteps(clip: AudioClip, settings: Settings): PipelineResult {
    val durationMs = clip.durationMs

    // Trim + min-duration gate. Silence never reaches STT, which also avoids
    // whisper's silence hallucinations ("Thank you.").
    val trimmed = AudioClip(AudioDsp.trimSilence(clip.samples))
    if (AudioDsp.isNoSpeech(trimmed.samples)) {
      logger.info("no speech detected in $durationMs ms; skipping transcription")
      return noSpeech()
    }

    // Transcribe, falling back to the local model if the primary fails.
    emit(PipelineEvent.Transcribing)
    val options = Providers.transcribeOptions(settings)
    var engine = engineName(settings.stt.engine)
    val raw = try {
      transcribeOnce(transcriber, trimmed, options)
    } catch (e: SttException.NoSpeech) {
      logger.info("transcriber reported no speech")
      return noSpeech()
    } catch (e: SttException) {
      val local = localFallback ?: return fail(e, engine)
      logger.warning("transcription failed (${e.javaClass.simpleName}, $engine); trying the local model")
      try {
        transcribeOnce(local, trimmed, options).also {
          engine = ENGINE_LOCAL
          emit(PipelineEvent.Notice(NoticeKind.LOCAL_FALLBACK, LOCAL_FALLBACK_MESSAGE))
        }
      } catch (localError: SttException.NoSpeech) {
        return noSpeech()
      } catch (localError: SttException) {
        logger.warning("local fallback transcription failed (${localError.javaClass.simpleName})")
        // The primary error is the one the user can act on.
        return fail(e, engine)
      }
    }
    logger.info("transcribed with $engine: ${trimmed.durationMs} ms of audio, ${raw.codePointLength()} chars")

    val text = clean(raw, settings)
    if (text.trimRust().isEmpty()) {
      logger.info("transcript empty after post-processing")
      return noSpeech()
    }
    return PipelineResult.Transcribed(text = text, rawText = raw, engine = engine, durationMs = durationMs)
  }

  /** Calls [engine], mapping stray I/O errors from adapters to [SttException]. */
  private suspend fun transcribeOnce(engine: Transcriber, clip: AudioClip, options: TranscribeOptions): String =
    try {
      engine.transcribe(clip, options)
    } catch (e: IOException) {
      throw SttException.fromIo(e)
    }

  /**
   * Post-processing plus cleanup (spec *Cleanup with timeout + guard +
   * fallback*). Never fails: every cleanup problem falls back to the rules text.
   */
  private suspend fun clean(raw: String, settings: Settings): String {
    val replacements = settings.dictionary.replacements
    val mode = settings.cleanup.mode
    if (mode == CleanupMode.RAW) {
      return PostProcessor.postprocess(raw, PostProcessOptions(removeFillers = false, replacements = replacements))
    }
    val rulesText = PostProcessor.postprocess(raw, PostProcessOptions(removeFillers = true, replacements = replacements))
    if (mode == CleanupMode.RULES || rulesText.trimRust().isEmpty()) return rulesText
    val cleaner = cleaner ?: run {
      logger.warning("llm cleanup selected but no cleaner is configured; using rules text")
      return rulesText
    }

    emit(PipelineEvent.Cleaning)
    val context = Providers.cleanupContext(settings)
    val outcome = withTimeoutOrNull(settings.cleanup.timeoutMs) { cleanOnce(cleaner, rulesText, context) }
    val result: Result<String> = when {
      outcome == null -> Result.failure(CleanupException.Timeout())
      outcome.isFailure -> outcome
      CleanupGuard.accept(rulesText, outcome.getOrThrow()) -> outcome
      else -> Result.failure(CleanupException.Rejected())
    }
    return result.fold(
      onSuccess = { out ->
        // The LLM may have re-spelled a replaced phrase.
        val cleaned = Dictionary.applyReplacements(out.trimRust(), replacements)
        logger.info("cleanup accepted: ${rulesText.codePointLength()} -> ${cleaned.codePointLength()} chars")
        cleaned
      },
      onFailure = { error ->
        logger.warning("cleanup fell back to rules text (${error.javaClass.simpleName})")
        emit(PipelineEvent.Notice(NoticeKind.CLEANUP_FALLBACK, error.message.orEmpty()))
        rulesText
      },
    )
  }

  /**
   * Calls [cleaner] and captures any failure (other than cancellation) as a
   * [CleanupException], so a misbehaving cleaner can never block insertion.
   */
  private suspend fun cleanOnce(cleaner: Cleaner, text: String, context: CleanupContext): Result<String> =
    try {
      Result.success(cleaner.clean(text, context))
    } catch (e: CancellationException) {
      throw e
    } catch (e: CleanupException) {
      Result.failure(e)
    } catch (e: IOException) {
      Result.failure(CleanupException.fromIo(e))
    } catch (e: Exception) {
      Result.failure(CleanupException.InvalidResponse(e))
    }

  private fun noSpeech(): PipelineResult.NoSpeech {
    emit(PipelineEvent.NoSpeech)
    return PipelineResult.NoSpeech
  }

  private fun fail(error: SttException, engine: String): PipelineResult.Failed {
    logger.warning("transcription failed (${error.javaClass.simpleName}, $engine)")
    emit(PipelineEvent.Failed(error.message.orEmpty()))
    return PipelineResult.Failed(error)
  }

  private fun emit(event: PipelineEvent) = onEvent(event)

  companion object {
    /** Notice shown when cloud STT failed and the local model was used instead. */
    const val LOCAL_FALLBACK_MESSAGE: String = "Offline — used local model"

    /** History `engine` value for the local whisper model. */
    const val ENGINE_LOCAL: String = "local"

    /** History `engine` value for the cloud STT provider. */
    const val ENGINE_CLOUD: String = "cloud"

    private val logger: Logger = Logger.getLogger(Pipeline::class.java.name)

    fun engineName(engine: SttEngine): String = when (engine) {
      SttEngine.LOCAL -> ENGINE_LOCAL
      SttEngine.CLOUD -> ENGINE_CLOUD
    }
  }
}
