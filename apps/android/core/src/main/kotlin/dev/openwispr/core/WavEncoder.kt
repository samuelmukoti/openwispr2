// In-memory 16-bit PCM mono WAV encoder, used for cloud STT uploads.
// Port of `crates/openwispr-core/src/wav.rs`.

package dev.openwispr.core

import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.floor

object WavEncoder {
  /** Size of the canonical RIFF/WAVE header written by [encode]. */
  const val HEADER_LEN: Int = 44

  private const val CHANNELS: Short = 1
  private const val BITS_PER_SAMPLE: Short = 16
  private const val BYTES_PER_SAMPLE: Int = BITS_PER_SAMPLE / 8

  /**
   * Encodes mono float samples as a 16-bit PCM WAV file. Samples outside
   * `[-1.0, 1.0]` are clamped and NaN becomes 0.
   *
   * @throws IllegalArgumentException if the file wouldn't fit in a byte array
   *   (over 18 hours at 16 kHz), which the recorder's maximum length rules out.
   */
  fun encode(samples: FloatArray, sampleRate: Int = AudioDsp.SAMPLE_RATE): ByteArray {
    require(sampleRate > 0) { "sample rate must be positive, got $sampleRate" }
    require(samples.size <= (Int.MAX_VALUE - HEADER_LEN) / BYTES_PER_SAMPLE) {
      "clip too long for a WAV file"
    }
    val dataLen = samples.size * BYTES_PER_SAMPLE
    val blockAlign = CHANNELS * BYTES_PER_SAMPLE
    val byteRate = sampleRate * blockAlign

    val out = ByteBuffer.allocate(HEADER_LEN + dataLen).order(ByteOrder.LITTLE_ENDIAN)
    out.put("RIFF".toByteArray(Charsets.US_ASCII))
    out.putInt(36 + dataLen)
    out.put("WAVE".toByteArray(Charsets.US_ASCII))
    out.put("fmt ".toByteArray(Charsets.US_ASCII))
    out.putInt(16) // fmt chunk size
    out.putShort(1) // PCM
    out.putShort(CHANNELS)
    out.putInt(sampleRate)
    out.putInt(byteRate)
    out.putShort(blockAlign.toShort())
    out.putShort(BITS_PER_SAMPLE)
    out.put("data".toByteArray(Charsets.US_ASCII))
    out.putInt(dataLen)
    check(out.position() == HEADER_LEN)

    for (s in samples) out.putShort(floatToShort(s))
    return out.array()
  }

  /** Scales to ±32767 and rounds half away from zero, like Rust's `f32::round`. */
  internal fun floatToShort(s: Float): Short {
    if (s.isNaN()) return 0
    val scaled = (s.coerceIn(-1f, 1f) * Short.MAX_VALUE).toDouble()
    val rounded = floor(abs(scaled) + 0.5)
    return (if (scaled < 0) -rounded else rounded).toInt().toShort()
  }
}
