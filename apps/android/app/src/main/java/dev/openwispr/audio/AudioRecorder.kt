// Microphone capture for the IME: AudioRecord with the VOICE_RECOGNITION
// source, 16 kHz mono PCM 16-bit, read on Dispatchers.IO into memory.
//
// - The VOICE_RECOGNITION source asks the platform for audio tuned for speech
//   recognition (no AGC/noise suppression on most devices).
// - Capture is capped at the max duration, so a stuck recording can't grow
//   without bound. ImeController stops at the same limit with its own timer.
// - start/stop/cancel must be called from one thread (the IME main thread).
//   The read loop owns the AudioRecord and releases it when it ends.
//
// Privacy: logs carry durations, levels and error codes only, never audio.

package dev.openwispr.audio

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.util.Log
import dev.openwispr.core.AudioClip
import dev.openwispr.core.AudioDsp
import dev.openwispr.core.Settings
import dev.openwispr.ime.Recorder
import dev.openwispr.ime.RecorderException
import kotlin.math.sqrt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val TAG = "AudioRecorder"

/**
 * [Recorder] over [AudioRecord].
 *
 * @param maxDurationSeconds read at each [start]; capture stops after this long.
 */
class AudioRecorder(
  private val context: Context,
  private val maxDurationSeconds: () -> Int = { Settings.DEFAULT_MAX_RECORDING_SECONDS },
) : Recorder {
  private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

  /** The capture in progress, if any. */
  private var current: Capture? = null

  @SuppressLint("MissingPermission") // Checked just below; AudioRecord also throws SecurityException.
  override fun start() {
    current?.let {
      Log.w(TAG, "start while recording; discarding the previous capture")
      cancel()
    }
    if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
      throw RecorderException(PERMISSION_MESSAGE)
    }

    val minBytes = AudioRecord.getMinBufferSize(SAMPLE_RATE, CHANNEL, ENCODING)
    if (minBytes <= 0) {
      Log.w(TAG, "getMinBufferSize failed ($minBytes)")
      throw RecorderException(OPEN_FAILED_MESSAGE)
    }
    val record = try {
      AudioRecord(SOURCE, SAMPLE_RATE, CHANNEL, ENCODING, maxOf(minBytes, BUFFER_BYTES))
    } catch (e: SecurityException) {
      throw RecorderException(PERMISSION_MESSAGE, e)
    } catch (e: Exception) {
      Log.w(TAG, "AudioRecord could not be created (${e.javaClass.simpleName})")
      throw RecorderException(OPEN_FAILED_MESSAGE, e)
    }
    if (record.state != AudioRecord.STATE_INITIALIZED) {
      Log.w(TAG, "AudioRecord did not initialize (state ${record.state})")
      record.release()
      throw RecorderException(OPEN_FAILED_MESSAGE)
    }
    try {
      record.startRecording()
    } catch (e: IllegalStateException) {
      record.release()
      throw RecorderException(OPEN_FAILED_MESSAGE, e)
    }
    if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
      // Another app (or a call) holds the mic.
      Log.w(TAG, "AudioRecord did not start recording")
      record.release()
      throw RecorderException(MIC_BUSY_MESSAGE)
    }

    val maxSamples = (maxDurationSeconds().coerceAtLeast(1).toLong() * SAMPLE_RATE)
      .coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    val capture = Capture(record, maxSamples)
    capture.job = ioScope.launch { capture.readLoop() }
    current = capture
    Log.d(TAG, "recording started")
  }

  override suspend fun stop(): AudioClip {
    val capture = current ?: throw RecorderException(NOT_RECORDING_MESSAGE)
    current = null
    capture.requestStop()
    capture.job?.join()

    logCapture(capture)
    val failed = capture.errorCode != 0
    if (failed) Log.w(TAG, "capture ended with error ${capture.errorCode} after ${capture.size} samples")
    if (failed && capture.size == 0) throw RecorderException(CAPTURE_FAILED_MESSAGE)
    val samples = withContext(Dispatchers.Default) { AudioDsp.shortToFloat(capture.samples()) }
    return AudioClip(samples, SAMPLE_RATE)
  }

  override fun cancel() {
    val capture = current ?: return
    current = null
    capture.requestStop()
    capture.job?.cancel()
    Log.d(TAG, "recording cancelled")
  }

  /** Duration and level for debugging silent captures (e.g. a mic blocked in the background). */
  private fun logCapture(capture: Capture) {
    if (!Log.isLoggable(TAG, Log.DEBUG)) return
    val durationMs = capture.size * 1000L / SAMPLE_RATE
    Log.d(TAG, "captured $durationMs ms, rms=${"%.4f".format(capture.rms())}, silenced=${capture.silenced}")
  }

  /** One recording: the AudioRecord and the samples read so far. */
  private class Capture(private val record: AudioRecord, private val maxSamples: Int) {
    var job: Job? = null

    /** Written by the read loop; read after [job] has completed. */
    var size: Int = 0
      private set
    private var data = ShortArray(minOf(INITIAL_CAPACITY, maxSamples))

    /** The negative AudioRecord.read result that ended capture, or 0. */
    @Volatile
    var errorCode: Int = 0
      private set

    /** True if the platform delivered silence instead of audio (API 29+). */
    @Volatile
    var silenced: Boolean = false
      private set

    @Volatile
    private var stopRequested = false
    private val lock = Any()
    private var released = false

    /** Blocking read loop, run on Dispatchers.IO. Releases the AudioRecord when done. */
    fun readLoop() {
      val chunk = ShortArray(CHUNK_SAMPLES)
      try {
        while (!stopRequested) {
          val room = maxSamples - size
          if (room <= 0) {
            Log.i(TAG, "max recording duration reached; capture stopped")
            break
          }
          val read = record.read(chunk, 0, minOf(chunk.size, room))
          when {
            read > 0 -> append(chunk, read)
            read == 0 -> if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) break
            else -> {
              errorCode = read
              break
            }
          }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
          silenced = record.activeRecordingConfiguration?.isClientSilenced == true
        }
      } finally {
        synchronized(lock) {
          if (!released) {
            released = true
            record.release()
          }
        }
      }
    }

    /** Unblocks the read loop. Safe from any thread, and after the loop has ended. */
    fun requestStop() {
      stopRequested = true
      synchronized(lock) {
        if (released) return
        try {
          record.stop()
        } catch (e: IllegalStateException) {
          Log.d(TAG, "AudioRecord.stop failed (${e.javaClass.simpleName})")
        }
      }
    }

    fun samples(): ShortArray = data.copyOf(size)

    fun rms(): Double {
      if (size == 0) return 0.0
      var sum = 0.0
      for (i in 0 until size) {
        val s = data[i] / 32768.0
        sum += s * s
      }
      return sqrt(sum / size)
    }

    private fun append(chunk: ShortArray, count: Int) {
      if (size + count > data.size) {
        data = data.copyOf(minOf(maxSamples, maxOf(size + count, data.size * 2)))
      }
      System.arraycopy(chunk, 0, data, size, count)
      size += count
    }
  }

  companion object {
    const val SAMPLE_RATE: Int = AudioDsp.SAMPLE_RATE

    private const val SOURCE = MediaRecorder.AudioSource.VOICE_RECOGNITION
    private const val CHANNEL = AudioFormat.CHANNEL_IN_MONO
    private const val ENCODING = AudioFormat.ENCODING_PCM_16BIT

    /** 100 ms per read. */
    private const val CHUNK_SAMPLES = SAMPLE_RATE / 10

    /** AudioRecord buffer: at least 500 ms, so a slow reader doesn't drop audio. */
    private const val BUFFER_BYTES = SAMPLE_RATE * 2 / 2

    /** 30 s before the first resize. */
    private const val INITIAL_CAPACITY = SAMPLE_RATE * 30

    const val PERMISSION_MESSAGE: String = "Microphone access is off. Open OpenWispr to allow it."
    const val OPEN_FAILED_MESSAGE: String = "Couldn't start the microphone."
    const val MIC_BUSY_MESSAGE: String = "The microphone is in use by another app."
    const val CAPTURE_FAILED_MESSAGE: String = "The microphone stopped working. Try again."
    const val NOT_RECORDING_MESSAGE: String = "Nothing was recorded."
  }
}
