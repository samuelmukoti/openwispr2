package dev.openwispr.core

import dev.openwispr.core.AudioDsp.SAMPLE_RATE
import dev.openwispr.core.WavEncoder.HEADER_LEN
import dev.openwispr.core.WavEncoder.encode
import dev.openwispr.core.WavEncoder.floatToShort
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows

/** The unit tests of `crates/openwispr-core/src/wav.rs`. */
class WavEncoderTest {
  private fun le(b: ByteArray): ByteBuffer = ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN)

  private fun u16At(b: ByteArray, i: Int): Int = le(b).getShort(i).toInt() and 0xFFFF

  private fun u32At(b: ByteArray, i: Int): Long = le(b).getInt(i).toLong() and 0xFFFF_FFFFL

  private fun sampleAt(b: ByteArray, n: Int): Short = le(b).getShort(HEADER_LEN + 2 * n)

  private fun ascii(b: ByteArray, from: Int): String = String(b, from, 4, Charsets.US_ASCII)

  @Test
  fun headerFieldsAndDataLength() {
    val wav = encode(FloatArray(1_600), SAMPLE_RATE)
    assertEquals(HEADER_LEN + 3_200, wav.size)
    assertEquals("RIFF", ascii(wav, 0))
    assertEquals(36L + 3_200, u32At(wav, 4))
    assertEquals("WAVE", ascii(wav, 8))
    assertEquals("fmt ", ascii(wav, 12))
    assertEquals(16L, u32At(wav, 16))
    assertEquals(1, u16At(wav, 20), "PCM format")
    assertEquals(1, u16At(wav, 22), "mono")
    assertEquals(16_000L, u32At(wav, 24), "sample rate")
    assertEquals(32_000L, u32At(wav, 28), "byte rate")
    assertEquals(2, u16At(wav, 32), "block align")
    assertEquals(16, u16At(wav, 34), "bits per sample")
    assertEquals("data", ascii(wav, 36))
    assertEquals(3_200L, u32At(wav, 40))
  }

  @Test
  fun defaultSampleRateIs16k() {
    assertEquals(16_000L, u32At(encode(FloatArray(1)), 24))
  }

  @Test
  fun emptyClipIsHeaderOnly() {
    val wav = encode(FloatArray(0), SAMPLE_RATE)
    assertEquals(HEADER_LEN, wav.size)
    assertEquals(36L, u32At(wav, 4))
    assertEquals(0L, u32At(wav, 40))
  }

  @Test
  fun samplesAreScaledAndClipped() {
    val wav = encode(floatArrayOf(0.0f, 0.5f, -0.5f, 1.0f, -1.0f, 2.5f, -7.0f, Float.NaN), SAMPLE_RATE)
    assertEquals(0.toShort(), sampleAt(wav, 0))
    assertEquals(16_384.toShort(), sampleAt(wav, 1))
    assertEquals((-16_384).toShort(), sampleAt(wav, 2))
    assertEquals(Short.MAX_VALUE, sampleAt(wav, 3))
    assertEquals((-Short.MAX_VALUE).toShort(), sampleAt(wav, 4))
    assertEquals(Short.MAX_VALUE, sampleAt(wav, 5))
    assertEquals((-Short.MAX_VALUE).toShort(), sampleAt(wav, 6))
    assertEquals(0.toShort(), sampleAt(wav, 7))
  }

  @Test
  fun roundingIsSymmetric() {
    // Rust's f32::round is half away from zero; Math.round would bias negatives up.
    for (s in floatArrayOf(0.5f, 0.25f, 1e-5f, 0.123_456f, 0.999_99f)) {
      assertEquals((-floatToShort(s)).toShort(), floatToShort(-s), "sample $s")
    }
    assertEquals(2.toShort(), floatToShort(1.6f / Short.MAX_VALUE))
    assertEquals((-2).toShort(), floatToShort(-1.6f / Short.MAX_VALUE))
    assertEquals(0.toShort(), floatToShort(0.4f / Short.MAX_VALUE))
  }

  @Test
  fun invalidSampleRateIsRejected() {
    assertThrows<IllegalArgumentException> { encode(FloatArray(1), 0) }
  }
}
