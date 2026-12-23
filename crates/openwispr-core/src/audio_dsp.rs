//! Audio conditioning: downmix, sample-format conversion, resampling to
//! 16 kHz and energy-based silence trimming.
//!
//! The analysis functions ([`trim_silence`], [`speech_duration_ms`],
//! [`is_no_speech`]) expect 16 kHz mono samples ([`SAMPLE_RATE`]).

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use crate::error::AudioError;
use crate::traits::SAMPLE_RATE;

/// Analysis frame length for silence detection.
pub const FRAME_MS: u32 = 30;
/// A frame counts as speech when its RMS level is at or above this (dBFS).
pub const SPEECH_THRESHOLD_DBFS: f32 = -45.0;
/// Audio kept before the first and after the last speech frame.
pub const PADDING_MS: u32 = 200;
/// Clips with less speech than this are treated as "no speech".
pub const MIN_SPEECH_MS: u64 = 300;

/// Chunk size hint for the FFT resampler (frames).
const RESAMPLE_CHUNK: usize = 1024;

/// Number of 16 kHz samples in one analysis frame (480).
const FRAME_LEN: usize = (SAMPLE_RATE * FRAME_MS / 1000) as usize;
/// Number of 16 kHz samples of padding on each side (3200).
const PADDING_LEN: usize = (SAMPLE_RATE * PADDING_MS / 1000) as usize;

/// Averages interleaved frames into one mono channel. A trailing partial
/// frame is dropped. `channels == 0` yields an empty buffer.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => interleaved.to_vec(),
        n => {
            let scale = 1.0 / n as f32;
            interleaved
                .chunks_exact(n)
                .map(|frame| frame.iter().sum::<f32>() * scale)
                .collect()
        }
    }
}

/// Converts signed 16-bit PCM to `f32` in `[-1.0, 1.0)`.
pub fn i16_to_f32(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

/// Resamples a mono clip from `from_rate` Hz to 16 kHz.
///
/// The output has `round(len * 16000 / from_rate)` samples (±1) and is aligned
/// with the input (the resampler's startup delay is trimmed).
pub fn resample_to_16k(samples: &[f32], from_rate: u32) -> Result<Vec<f32>, AudioError> {
    if from_rate == 0 {
        return Err(AudioError::Resample("input sample rate is 0".into()));
    }
    if from_rate == SAMPLE_RATE || samples.is_empty() {
        return Ok(samples.to_vec());
    }

    let mut resampler = Fft::<f32>::new(
        from_rate as usize,
        SAMPLE_RATE as usize,
        RESAMPLE_CHUNK,
        1,
        FixedSync::Both,
    )
    .map_err(|e| AudioError::Resample(e.to_string()))?;

    let input = InterleavedSlice::new(samples, 1, samples.len())
        .map_err(|e| AudioError::Resample(e.to_string()))?;
    let output = resampler
        .process_all(&input, samples.len(), None)
        .map_err(|e| AudioError::Resample(e.to_string()))?;
    Ok(output.take_data())
}

/// Linear RMS level equivalent to [`SPEECH_THRESHOLD_DBFS`].
fn threshold_rms() -> f32 {
    10f32.powf(SPEECH_THRESHOLD_DBFS / 20.0)
}

fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / frame.len() as f64).sqrt() as f32
}

/// Iterates over `(start, len)` of every analysis frame at or above the
/// speech threshold. The last frame may be shorter than [`FRAME_LEN`].
fn speech_frames(samples: &[f32]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let threshold = threshold_rms();
    samples
        .chunks(FRAME_LEN)
        .enumerate()
        .filter(move |(_, frame)| rms(frame) >= threshold)
        .map(|(i, frame)| (i * FRAME_LEN, frame.len()))
}

/// Drops leading and trailing silence from a 16 kHz clip, keeping
/// [`PADDING_MS`] of audio on each side of the speech region. Returns an empty
/// slice when no frame reaches the speech threshold.
pub fn trim_silence(samples: &[f32]) -> &[f32] {
    let mut frames = speech_frames(samples);
    let Some((first_start, first_len)) = frames.next() else {
        return &samples[..0];
    };
    let (last_start, last_len) = frames.last().unwrap_or((first_start, first_len));

    let start = first_start.saturating_sub(PADDING_LEN);
    let end = (last_start + last_len + PADDING_LEN).min(samples.len());
    &samples[start..end]
}

/// Total duration of the frames at or above the speech threshold in a 16 kHz clip.
pub fn speech_duration_ms(samples: &[f32]) -> u64 {
    let speech_samples: usize = speech_frames(samples).map(|(_, len)| len).sum();
    speech_samples as u64 * 1000 / u64::from(SAMPLE_RATE)
}

/// True when a 16 kHz clip has less than [`MIN_SPEECH_MS`] of speech frames.
pub fn is_no_speech(samples: &[f32]) -> bool {
    speech_duration_ms(samples) < MIN_SPEECH_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine(freq: f32, amplitude: f32, rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|n| amplitude * (2.0 * PI * freq * n as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn constants_match_spec() {
        assert_eq!(FRAME_LEN, 480);
        assert_eq!(PADDING_LEN, 3200);
        assert!((threshold_rms() - 0.005_623).abs() < 1e-5);
    }

    #[test]
    fn downmix_averages_channels() {
        let stereo = [1.0, 0.0, 0.5, -0.5, -1.0, -1.0, 0.25];
        assert_eq!(downmix_to_mono(&stereo, 2), vec![0.5, 0.0, -1.0]);
        assert_eq!(downmix_to_mono(&[0.1, 0.2], 1), vec![0.1, 0.2]);
        assert!(downmix_to_mono(&[0.1, 0.2], 0).is_empty());
    }

    #[test]
    fn i16_conversion_range() {
        let out = i16_to_f32(&[0, i16::MIN, i16::MAX, 16384]);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1], -1.0);
        assert!(out[2] < 1.0 && out[2] > 0.9999);
        assert_eq!(out[3], 0.5);
    }

    #[test]
    fn stereo_48k_becomes_mono_16k_with_correct_length() {
        let frames = 48_000;
        let left = sine(440.0, 0.5, 48_000, frames);
        let interleaved: Vec<f32> = left.iter().flat_map(|&s| [s, s]).collect();

        let mono = downmix_to_mono(&interleaved, 2);
        assert_eq!(mono.len(), frames);
        let out = resample_to_16k(&mono, 48_000).unwrap();
        assert!(
            out.len().abs_diff(16_000) <= 1,
            "got {} samples, expected 16000 ± 1",
            out.len()
        );
    }

    #[test]
    fn resample_odd_rate_length() {
        let input = sine(300.0, 0.3, 44_100, 44_100 / 2);
        let out = resample_to_16k(&input, 44_100).unwrap();
        assert!(out.len().abs_diff(8_000) <= 1, "got {}", out.len());
    }

    #[test]
    fn resample_preserves_sine_energy() {
        let input = sine(440.0, 0.5, 48_000, 48_000);
        let out = resample_to_16k(&input, 48_000).unwrap();
        // Skip the edges, where the filter sees the clip boundary.
        let middle = &out[1_600..out.len() - 1_600];
        let expected = 0.5 / 2f32.sqrt();
        let got = rms(middle);
        assert!(
            (got - expected).abs() / expected < 0.02,
            "rms {got}, expected {expected}"
        );
    }

    #[test]
    fn resample_passthrough_and_errors() {
        let input = vec![0.1, -0.2, 0.3];
        assert_eq!(resample_to_16k(&input, 16_000).unwrap(), input);
        assert!(resample_to_16k(&[], 48_000).unwrap().is_empty());
        assert!(matches!(
            resample_to_16k(&input, 0),
            Err(AudioError::Resample(_))
        ));
    }

    #[test]
    fn silence_is_no_speech() {
        let silence = vec![0.0; 16_000];
        assert!(is_no_speech(&silence));
        assert_eq!(speech_duration_ms(&silence), 0);
        assert!(trim_silence(&silence).is_empty());

        // Background noise at -60 dBFS RMS is still silence.
        let quiet = sine(200.0, 0.001 * 2f32.sqrt(), SAMPLE_RATE, 16_000);
        assert!(is_no_speech(&quiet));
        assert!(trim_silence(&quiet).is_empty());

        assert!(is_no_speech(&[]));
        assert!(trim_silence(&[]).is_empty());
    }

    #[test]
    fn short_speech_is_no_speech() {
        // 240 ms of tone (8 frames) is below the 300 ms minimum.
        let mut clip = vec![0.0; 9_600];
        clip.extend(sine(440.0, 0.5, SAMPLE_RATE, 3_840));
        clip.extend(vec![0.0; 9_600]);
        assert_eq!(speech_duration_ms(&clip), 240);
        assert!(is_no_speech(&clip));
    }

    #[test]
    fn trim_keeps_speech_region_plus_padding() {
        // 960 ms silence, 480 ms tone, 960 ms silence, all frame-aligned.
        let lead = 32 * FRAME_LEN;
        let speech = 16 * FRAME_LEN;
        let mut clip = vec![0.0; lead];
        let tone = sine(440.0, 0.5, SAMPLE_RATE, speech);
        clip.extend(&tone);
        clip.extend(vec![0.0; lead]);

        assert_eq!(speech_duration_ms(&clip), 480);
        assert!(!is_no_speech(&clip));

        let trimmed = trim_silence(&clip);
        assert_eq!(trimmed.len(), PADDING_LEN + speech + PADDING_LEN);
        assert_eq!(&trimmed[PADDING_LEN..PADDING_LEN + speech], &tone[..]);
        assert!(trimmed[..PADDING_LEN].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn trim_padding_is_clamped_to_clip_bounds() {
        // Speech right at the start and end: padding cannot extend past the clip.
        let mut clip = sine(440.0, 0.5, SAMPLE_RATE, 10 * FRAME_LEN);
        clip.extend(vec![0.0; 2 * FRAME_LEN]);
        clip.extend(sine(440.0, 0.5, SAMPLE_RATE, 10 * FRAME_LEN));
        assert_eq!(trim_silence(&clip).len(), clip.len());
    }
}
