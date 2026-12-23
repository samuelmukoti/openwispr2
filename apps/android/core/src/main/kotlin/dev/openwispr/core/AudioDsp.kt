// Audio conditioning: sample-format conversion, downmix, resampling to
// 16 kHz and energy-based silence trimming.
// Port of `crates/openwispr-core/src/audio_dsp.rs`.
//
// Android records 16 kHz mono PCM_16BIT directly (`AudioRecord`), so the usual
// path is `shortToFloat` -> `trimSilence` / `isNoSpeech`. `downmixToMono` and
// `resampleTo16k` exist for devices that can't honour that format.
//
// The analysis functions (`trimSilence`, `speechDurationMs`, `isNoSpeech`)
// expect 16 kHz mono samples (`SAMPLE_RATE`).

package dev.openwispr.core

import kotlin.math.pow
import kotlin.math.roundToLong
import kotlin.math.sqrt

object AudioDsp {
  /** Sample rate of every clip handed to STT. */
  const val SAMPLE_RATE: Int = 16_000

  /** Analysis frame length for silence detection. */
  const val FRAME_MS: Int = 30

  /** A frame counts as speech when its RMS level is at or above this (dBFS). */
  const val SPEECH_THRESHOLD_DBFS: Float = -45.0f

  /** Audio kept before the first and after the last speech frame. */
  const val PADDING_MS: Int = 200

  /** Clips with less speech than this are treated as "no speech". */
  const val MIN_SPEECH_MS: Long = 300

  /** Number of 16 kHz samples in one analysis frame (480). */
  internal const val FRAME_LEN: Int = SAMPLE_RATE * FRAME_MS / 1000

  /** Number of 16 kHz samples of padding on each side (3200). */
  internal const val PADDING_LEN: Int = SAMPLE_RATE * PADDING_MS / 1000

  /** Linear RMS level equivalent to [SPEECH_THRESHOLD_DBFS]. */
  internal val THRESHOLD_RMS: Float = 10f.pow(SPEECH_THRESHOLD_DBFS / 20f)

  /** Converts signed 16-bit PCM to floats in `[-1.0, 1.0)`. */
  fun shortToFloat(samples: ShortArray): FloatArray =
    FloatArray(samples.size) { samples[it] / 32768f }

  /**
   * Averages interleaved frames into one mono channel. A trailing partial
   * frame is dropped. `channels <= 0` yields an empty array.
   */
  fun downmixToMono(interleaved: FloatArray, channels: Int): FloatArray = when {
    channels <= 0 -> FloatArray(0)
    channels == 1 -> interleaved.copyOf()
    else -> {
      val scale = 1f / channels
      FloatArray(interleaved.size / channels) { frame ->
        var sum = 0f
        val base = frame * channels
        for (c in 0 until channels) sum += interleaved[base + c]
        sum * scale
      }
    }
  }

  /**
   * Resamples a mono clip from [fromRate] Hz to 16 kHz by linear
   * interpolation.
   *
   * This is a fallback for devices that can't record at 16 kHz. It has no
   * anti-aliasing filter, so content above 8 kHz folds back when
   * downsampling; Whisper tolerates that for speech. The output has
   * `round(size * 16000 / fromRate)` samples and is aligned with the input.
   *
   * @throws IllegalArgumentException if [fromRate] is not positive.
   */
  fun resampleTo16k(samples: FloatArray, fromRate: Int): FloatArray {
    require(fromRate > 0) { "input sample rate must be positive, got $fromRate" }
    if (fromRate == SAMPLE_RATE || samples.isEmpty()) return samples.copyOf()

    val outLen = (samples.size.toLong() * SAMPLE_RATE / fromRate.toDouble()).roundToLong()
    require(outLen <= Int.MAX_VALUE) { "resampled clip is too long" }
    val step = fromRate.toDouble() / SAMPLE_RATE
    val last = samples.size - 1
    return FloatArray(outLen.toInt()) { i ->
      val pos = i * step
      val index = pos.toInt()
      if (index >= last) {
        samples[last]
      } else {
        val frac = (pos - index).toFloat()
        samples[index] + (samples[index + 1] - samples[index]) * frac
      }
    }
  }

  /** RMS level of `samples[start until end]`, accumulated in double precision. */
  internal fun rms(samples: FloatArray, start: Int = 0, end: Int = samples.size): Float {
    if (end <= start) return 0f
    var sumSq = 0.0
    for (i in start until end) {
      val s = samples[i].toDouble()
      sumSq += s * s
    }
    return sqrt(sumSq / (end - start)).toFloat()
  }

  /**
   * Calls [action] with `(start, length)` for every analysis frame at or above
   * the speech threshold. The last frame may be shorter than [FRAME_LEN].
   */
  private inline fun forEachSpeechFrame(samples: FloatArray, action: (start: Int, length: Int) -> Unit) {
    var start = 0
    while (start < samples.size) {
      val end = minOf(start + FRAME_LEN, samples.size)
      if (rms(samples, start, end) >= THRESHOLD_RMS) action(start, end - start)
      start = end
    }
  }

  /**
   * Drops leading and trailing silence from a 16 kHz clip, keeping
   * [PADDING_MS] of audio on each side of the speech region. Returns an empty
   * array when no frame reaches the speech threshold.
   */
  fun trimSilence(samples: FloatArray): FloatArray {
    var firstStart = -1
    var lastEnd = -1
    forEachSpeechFrame(samples) { start, length ->
      if (firstStart < 0) firstStart = start
      lastEnd = start + length
    }
    if (firstStart < 0) return FloatArray(0)

    val start = maxOf(firstStart - PADDING_LEN, 0)
    val end = minOf(lastEnd + PADDING_LEN, samples.size)
    return samples.copyOfRange(start, end)
  }

  /** Total duration of the frames at or above the speech threshold in a 16 kHz clip. */
  fun speechDurationMs(samples: FloatArray): Long {
    var speechSamples = 0L
    forEachSpeechFrame(samples) { _, length -> speechSamples += length }
    return speechSamples * 1000 / SAMPLE_RATE
  }

  /** True when a 16 kHz clip has less than [MIN_SPEECH_MS] of speech frames. */
  fun isNoSpeech(samples: FloatArray): Boolean = speechDurationMs(samples) < MIN_SPEECH_MS
}
