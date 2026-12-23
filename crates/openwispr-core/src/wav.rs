//! In-memory 16-bit PCM mono WAV encoder, used for cloud STT uploads.

/// Size of the canonical RIFF/WAVE header written by [`encode_wav`].
pub const WAV_HEADER_LEN: usize = 44;

const CHANNELS: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const BYTES_PER_SAMPLE: u32 = (BITS_PER_SAMPLE / 8) as u32;

/// Encodes mono `f32` samples as a 16-bit PCM WAV file. Samples outside
/// `[-1.0, 1.0]` are clamped and NaN becomes 0.
///
/// # Panics
/// If the data would exceed the 4 GiB RIFF limit (over 37 hours at 16 kHz),
/// which the recorder's maximum length rules out.
pub fn encode_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(samples.len())
        .ok()
        .and_then(|n| n.checked_mul(BYTES_PER_SAMPLE))
        .filter(|&n| n <= u32::MAX - (WAV_HEADER_LEN as u32 - 8))
        .expect("clip too long for a WAV file");
    let block_align = CHANNELS * BITS_PER_SAMPLE / 8;
    let byte_rate = sample_rate * u32::from(block_align);

    let mut out = Vec::with_capacity(WAV_HEADER_LEN + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    debug_assert_eq!(out.len(), WAV_HEADER_LEN);

    for &s in samples {
        out.extend_from_slice(&f32_to_i16(s).to_le_bytes());
    }
    out
}

fn f32_to_i16(s: f32) -> i16 {
    if s.is_nan() {
        return 0;
    }
    (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::SAMPLE_RATE;

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
    }
    fn sample_at(b: &[u8], n: usize) -> i16 {
        let i = WAV_HEADER_LEN + 2 * n;
        i16::from_le_bytes([b[i], b[i + 1]])
    }

    #[test]
    fn header_fields_and_data_length() {
        let samples = vec![0.0f32; 1_600];
        let wav = encode_wav(&samples, SAMPLE_RATE);
        assert_eq!(wav.len(), WAV_HEADER_LEN + 3_200);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32_at(&wav, 4), 36 + 3_200);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32_at(&wav, 16), 16);
        assert_eq!(u16_at(&wav, 20), 1, "PCM format");
        assert_eq!(u16_at(&wav, 22), 1, "mono");
        assert_eq!(u32_at(&wav, 24), 16_000, "sample rate");
        assert_eq!(u32_at(&wav, 28), 32_000, "byte rate");
        assert_eq!(u16_at(&wav, 32), 2, "block align");
        assert_eq!(u16_at(&wav, 34), 16, "bits per sample");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32_at(&wav, 40), 3_200);
    }

    #[test]
    fn empty_clip_is_header_only() {
        let wav = encode_wav(&[], SAMPLE_RATE);
        assert_eq!(wav.len(), WAV_HEADER_LEN);
        assert_eq!(u32_at(&wav, 4), 36);
        assert_eq!(u32_at(&wav, 40), 0);
    }

    #[test]
    fn samples_are_scaled_and_clipped() {
        let wav = encode_wav(
            &[0.0, 0.5, -0.5, 1.0, -1.0, 2.5, -7.0, f32::NAN],
            SAMPLE_RATE,
        );
        assert_eq!(sample_at(&wav, 0), 0);
        assert_eq!(sample_at(&wav, 1), 16_384);
        assert_eq!(sample_at(&wav, 2), -16_384);
        assert_eq!(sample_at(&wav, 3), i16::MAX);
        assert_eq!(sample_at(&wav, 4), -i16::MAX);
        assert_eq!(sample_at(&wav, 5), i16::MAX);
        assert_eq!(sample_at(&wav, 6), -i16::MAX);
        assert_eq!(sample_at(&wav, 7), 0);
    }
}
