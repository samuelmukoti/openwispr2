package dev.openwispr.core

import dev.openwispr.core.AudioDsp.FRAME_LEN
import dev.openwispr.core.AudioDsp.PADDING_LEN
import dev.openwispr.core.AudioDsp.SAMPLE_RATE
import dev.openwispr.core.AudioDsp.THRESHOLD_RMS
import dev.openwispr.core.AudioDsp.downmixToMono
import dev.openwispr.core.AudioDsp.isNoSpeech
import dev.openwispr.core.AudioDsp.resampleTo16k
import dev.openwispr.core.AudioDsp.rms
import dev.openwispr.core.AudioDsp.shortToFloat
import dev.openwispr.core.AudioDsp.speechDurationMs
import dev.openwispr.core.AudioDsp.trimSilence
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin
import kotlin.math.sqrt
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows

/** The unit tests of `crates/openwispr-core/src/audio_dsp.rs`. */
class AudioDspTest {
  private fun sine(freq: Float, amplitude: Float, rate: Int, len: Int): FloatArray =
    FloatArray(len) { n -> amplitude * sin(2f * PI.toFloat() * freq * n / rate) }

  private fun concat(vararg parts: FloatArray): FloatArray =
    parts.fold(FloatArray(0)) { acc, part -> acc + part }

  private fun assertWithin(expected: Int, actual: Int, tolerance: Int) =
    assertTrue(abs(actual - expected) <= tolerance, "got $actual, expected $expected ± $tolerance")

  @Test
  fun constantsMatchSpec() {
    assertEquals(480, FRAME_LEN)
    assertEquals(3200, PADDING_LEN)
    assertEquals(0.005_623f, THRESHOLD_RMS, 1e-5f)
  }

  @Test
  fun downmixAveragesChannels() {
    val stereo = floatArrayOf(1.0f, 0.0f, 0.5f, -0.5f, -1.0f, -1.0f, 0.25f)
    assertArrayEquals(floatArrayOf(0.5f, 0.0f, -1.0f), downmixToMono(stereo, 2))
    assertArrayEquals(floatArrayOf(0.1f, 0.2f), downmixToMono(floatArrayOf(0.1f, 0.2f), 1))
    assertEquals(0, downmixToMono(floatArrayOf(0.1f, 0.2f), 0).size)
  }

  @Test
  fun shortConversionRange() {
    val out = shortToFloat(shortArrayOf(0, Short.MIN_VALUE, Short.MAX_VALUE, 16384))
    assertEquals(0.0f, out[0])
    assertEquals(-1.0f, out[1])
    assertTrue(out[2] < 1.0f && out[2] > 0.9999f)
    assertEquals(0.5f, out[3])
  }

  @Test
  fun stereo48kBecomesMono16kWithCorrectLength() {
    val frames = 48_000
    val left = sine(440f, 0.5f, 48_000, frames)
    val interleaved = FloatArray(frames * 2) { left[it / 2] }

    val mono = downmixToMono(interleaved, 2)
    assertEquals(frames, mono.size)
    val out = resampleTo16k(mono, 48_000)
    assertWithin(16_000, out.size, 1)
  }

  @Test
  fun resampleOddRateLength() {
    val input = sine(300f, 0.3f, 44_100, 44_100 / 2)
    assertWithin(8_000, resampleTo16k(input, 44_100).size, 1)
  }

  @Test
  fun resampleUpsamplesLength() {
    val input = sine(300f, 0.3f, 8_000, 8_000)
    assertWithin(16_000, resampleTo16k(input, 8_000).size, 1)
  }

  @Test
  fun resamplePreservesSineEnergy() {
    val input = sine(440f, 0.5f, 48_000, 48_000)
    val out = resampleTo16k(input, 48_000)
    // Skip the edges, as the Rust test does.
    val expected = 0.5f / sqrt(2f)
    val got = rms(out, 1_600, out.size - 1_600)
    assertTrue(abs(got - expected) / expected < 0.02f, "rms $got, expected $expected")
  }

  @Test
  fun resampleIsAlignedWithInput() {
    // A 48 kHz ramp: output sample i sits at input position 3i.
    val input = FloatArray(4_800) { it.toFloat() }
    val out = resampleTo16k(input, 48_000)
    assertEquals(1_600, out.size)
    for (i in out.indices) assertEquals(3f * i, out[i])
  }

  @Test
  fun resamplePassthroughAndErrors() {
    val input = floatArrayOf(0.1f, -0.2f, 0.3f)
    assertArrayEquals(input, resampleTo16k(input, 16_000))
    assertEquals(0, resampleTo16k(FloatArray(0), 48_000).size)
    assertThrows<IllegalArgumentException> { resampleTo16k(input, 0) }
    assertThrows<IllegalArgumentException> { resampleTo16k(input, -16_000) }
  }

  @Test
  fun silenceIsNoSpeech() {
    val silence = FloatArray(16_000)
    assertTrue(isNoSpeech(silence))
    assertEquals(0L, speechDurationMs(silence))
    assertEquals(0, trimSilence(silence).size)

    // Background noise at -60 dBFS RMS is still silence.
    val quiet = sine(200f, 0.001f * sqrt(2f), SAMPLE_RATE, 16_000)
    assertTrue(isNoSpeech(quiet))
    assertEquals(0, trimSilence(quiet).size)

    assertTrue(isNoSpeech(FloatArray(0)))
    assertEquals(0, trimSilence(FloatArray(0)).size)
  }

  @Test
  fun shortSpeechIsNoSpeech() {
    // 240 ms of tone (8 frames) is below the 300 ms minimum.
    val clip = concat(FloatArray(9_600), sine(440f, 0.5f, SAMPLE_RATE, 3_840), FloatArray(9_600))
    assertEquals(240L, speechDurationMs(clip))
    assertTrue(isNoSpeech(clip))
  }

  @Test
  fun trimKeepsSpeechRegionPlusPadding() {
    // 960 ms silence, 480 ms tone, 960 ms silence, all frame-aligned.
    val lead = 32 * FRAME_LEN
    val speech = 16 * FRAME_LEN
    val tone = sine(440f, 0.5f, SAMPLE_RATE, speech)
    val clip = concat(FloatArray(lead), tone, FloatArray(lead))

    assertEquals(480L, speechDurationMs(clip))
    assertFalse(isNoSpeech(clip))

    val trimmed = trimSilence(clip)
    assertEquals(PADDING_LEN + speech + PADDING_LEN, trimmed.size)
    assertArrayEquals(tone, trimmed.copyOfRange(PADDING_LEN, PADDING_LEN + speech))
    assertTrue(trimmed.copyOfRange(0, PADDING_LEN).all { it == 0f })
  }

  @Test
  fun trimPaddingIsClampedToClipBounds() {
    // Speech right at the start and end: padding cannot extend past the clip.
    val clip = concat(
      sine(440f, 0.5f, SAMPLE_RATE, 10 * FRAME_LEN),
      FloatArray(2 * FRAME_LEN),
      sine(440f, 0.5f, SAMPLE_RATE, 10 * FRAME_LEN),
    )
    assertEquals(clip.size, trimSilence(clip).size)
  }

  @Test
  fun trailingPartialFrameCounts() {
    // 10 full frames of silence, then a 100-sample loud tail (6 ms).
    val clip = concat(FloatArray(10 * FRAME_LEN), FloatArray(100) { 0.5f })
    assertEquals(6L, speechDurationMs(clip))
    val trimmed = trimSilence(clip)
    assertEquals(PADDING_LEN + 100, trimmed.size)
  }
}
