//! ReplayGain processing — a Rust port of the app's `ReplayGainAudioProcessor`
//! and `ByteUtils`.
//!
//! Computes the gain adjustment for track/album ReplayGain modes (with preamp
//! and peak limiting) and applies it to encoded PCM buffers in any of the
//! media3-supported encodings (8/16/24/32-bit int and float, both endians).
//!
//! Faithfulness notes:
//! - Kotlin's `roundToInt`/`roundToLong` delegate to `Math.round`, which rounds
//!   half towards positive infinity; Rust's `f32::round` rounds half away from
//!   zero. `kotlin_round` reproduces the Kotlin behavior exactly.
//! - A peak of exactly 0 yields an infinite peak limit (no limiting), matching
//!   `log10(0) = -inf` in the original.

/// ReplayGain mode: use album or track tags, or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayGainMode {
    Album,
    Track,
    Off,
}

impl ReplayGainMode {
    pub fn is_on(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// ReplayGain tag values for a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayGain {
    pub album_gain: f32,
    pub track_gain: f32,
    pub album_peak: f32,
    pub track_peak: f32,
}

impl ReplayGain {
    pub const EMPTY: Self = Self {
        album_gain: 0.0,
        track_gain: 0.0,
        album_peak: 1.0,
        track_peak: 1.0,
    };
}

/// Compute the gain adjustment in dB (port of the processor's `gain` property).
pub fn compute_gain_db(
    mode: ReplayGainMode,
    gain: Option<&ReplayGain>,
    pre_amp_gain: f32,
    pre_amp_gain_without_tag: f32,
) -> f32 {
    let Some(rg) = gain else {
        return 0.0;
    };
    let (mut adjust_db, peak) = match mode {
        ReplayGainMode::Album => (
            if rg.album_gain != 0.0 {
                rg.album_gain
            } else {
                rg.track_gain
            },
            if rg.album_peak != 1.0 {
                rg.album_peak
            } else {
                rg.track_peak
            },
        ),
        ReplayGainMode::Track => (
            if rg.track_gain != 0.0 {
                rg.track_gain
            } else {
                rg.album_gain
            },
            if rg.track_peak != 1.0 {
                rg.track_peak
            } else {
                rg.album_peak
            },
        ),
        ReplayGainMode::Off => return 0.0,
    };

    if adjust_db == 0.0 {
        adjust_db = pre_amp_gain_without_tag;
    } else {
        adjust_db += pre_amp_gain;
        if (0.0..=1.0).contains(&peak) {
            let peak_db = -20.0 * (peak as f64).log10() as f32;
            adjust_db = adjust_db.min(peak_db);
        }
    }
    adjust_db
}

/// Kotlin `Math.round` semantics: floor(x + 0.5) (half towards +inf).
fn kotlin_round_f32(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}

fn kotlin_round_f64(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// PCM encoding supported by the processor (mirrors media3 `C.ENCODING_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmEncoding {
    Pcm8,
    Pcm16Le,
    Pcm16Be,
    Pcm24Le,
    Pcm24Be,
    Pcm32Le,
    Pcm32Be,
    F32Le,
    F32Be,
}

impl PcmEncoding {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Pcm8 => 1,
            Self::Pcm16Le | Self::Pcm16Be => 2,
            Self::Pcm24Le | Self::Pcm24Be => 3,
            Self::Pcm32Le | Self::Pcm32Be | Self::F32Le | Self::F32Be => 4,
        }
    }

    /// Read one sample from `bytes` (must be exactly `bytes_per_sample` long).
    pub fn read_sample(self, bytes: &[u8]) -> f32 {
        match self {
            Self::Pcm8 => (bytes[0] as i32 - 128) as f32 / 128.0,
            Self::Pcm16Le => i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32768.0,
            Self::Pcm16Be => i16::from_be_bytes([bytes[0], bytes[1]]) as f32 / 32768.0,
            Self::Pcm24Le => {
                let raw = bytes[0] as i32 | (bytes[1] as i32) << 8 | (bytes[2] as i32) << 16;
                sign_extend24(raw) as f32 / 8388608.0
            }
            Self::Pcm24Be => {
                let raw = (bytes[0] as i32) << 16 | (bytes[1] as i32) << 8 | bytes[2] as i32;
                sign_extend24(raw) as f32 / 8388608.0
            }
            Self::Pcm32Le => {
                let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                (v as f64 / 2147483648.0) as f32
            }
            Self::Pcm32Be => {
                let v = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                (v as f64 / 2147483648.0) as f32
            }
            Self::F32Le => {
                f32::from_bits(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            }
            Self::F32Be => {
                f32::from_bits(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            }
        }
    }

    /// Write one sample into `out` (must be exactly `bytes_per_sample` long).
    pub fn write_sample(self, sample: f32, out: &mut [u8]) {
        match self {
            Self::Pcm8 => {
                let value = (kotlin_round_f32(sample * 128.0) + 128).clamp(0, 255);
                out[0] = value as u8;
            }
            Self::Pcm16Le | Self::Pcm16Be => {
                let v = kotlin_round_f32(sample * 32768.0).clamp(-32768, 32767) as i16;
                let bytes = if self == Self::Pcm16Le {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                };
                out[..2].copy_from_slice(&bytes);
            }
            Self::Pcm24Le | Self::Pcm24Be => {
                let v = kotlin_round_f32(sample * 8388608.0).clamp(-8388608, 8388607);
                let bytes = if self == Self::Pcm24Le {
                    [v as u8, (v >> 8) as u8, (v >> 16) as u8]
                } else {
                    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
                };
                out[..3].copy_from_slice(&bytes);
            }
            Self::Pcm32Le | Self::Pcm32Be => {
                let v = kotlin_round_f64(sample as f64 * 2147483648.0)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let bytes = if self == Self::Pcm32Le {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                };
                out[..4].copy_from_slice(&bytes);
            }
            Self::F32Le => out[..4].copy_from_slice(&sample.to_bits().to_le_bytes()),
            Self::F32Be => out[..4].copy_from_slice(&sample.to_bits().to_be_bytes()),
        }
    }
}

fn sign_extend24(raw: i32) -> i32 {
    const INT24_SIGN_BIT: i32 = 0x800000;
    const INT24_SIGN_EXTENSION: i32 = -0x1000000;
    if raw & INT24_SIGN_BIT != 0 {
        raw | INT24_SIGN_EXTENSION
    } else {
        raw
    }
}

/// Apply a gain adjustment (in dB) to an encoded PCM buffer in place
/// (port of the processor's `queueInput`). Trailing bytes that do not form a
/// complete sample are left untouched, matching the original's copy-through.
pub fn apply_gain(buffer: &mut [u8], encoding: PcmEncoding, gain_db: f32) {
    if buffer.is_empty() || gain_db == 0.0 {
        return;
    }
    let delta = 10f64.powf(gain_db as f64 / 20.0) as f32;
    if !delta.is_finite() {
        return;
    }
    // Specialized loops for the encodings the audio pipeline produces most;
    // they avoid the per-sample encoding match and slice indexing and let the
    // compiler vectorize. Math mirrors read_sample/write_sample exactly.
    match encoding {
        PcmEncoding::Pcm16Le => {
            for chunk in buffer.as_chunks_mut::<2>().0 {
                let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0 * delta;
                let v = kotlin_round_f32(sample * 32768.0).clamp(-32768, 32767) as i16;
                chunk.copy_from_slice(&v.to_le_bytes());
            }
        }
        PcmEncoding::F32Le => {
            for chunk in buffer.as_chunks_mut::<4>().0 {
                let sample =
                    f32::from_bits(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                chunk.copy_from_slice(&(sample * delta).to_bits().to_le_bytes());
            }
        }
        _ => {
            let bps = encoding.bytes_per_sample();
            let sample_count = buffer.len() / bps;
            for i in 0..sample_count {
                let sample = {
                    let chunk = &buffer[i * bps..(i + 1) * bps];
                    encoding.read_sample(chunk)
                } * delta;
                encoding.write_sample(sample, &mut buffer[i * bps..(i + 1) * bps]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_gain_specialized_matches_generic_loop() {
        let data: Vec<u8> = (0..4096).map(|i| ((i * 37) % 256) as u8).collect();
        for enc in [PcmEncoding::Pcm16Le, PcmEncoding::F32Le] {
            let mut specialized = data.clone();
            apply_gain(&mut specialized, enc, -6.0);

            let mut generic = data.clone();
            let delta = 10f64.powf(-6.0f64 / 20.0) as f32;
            let bps = enc.bytes_per_sample();
            for i in 0..generic.len() / bps {
                let sample = {
                    let chunk = &generic[i * bps..(i + 1) * bps];
                    enc.read_sample(chunk)
                } * delta;
                enc.write_sample(sample, &mut generic[i * bps..(i + 1) * bps]);
            }
            assert_eq!(specialized, generic, "mismatch for {enc:?}");
        }
    }

    #[test]
    fn gain_db_off_and_missing_are_zero() {
        let rg = ReplayGain {
            album_gain: -3.0,
            track_gain: -2.0,
            album_peak: 0.9,
            track_peak: 0.8,
        };
        assert_eq!(
            compute_gain_db(ReplayGainMode::Off, Some(&rg), 0.0, 0.0),
            0.0
        );
        assert_eq!(compute_gain_db(ReplayGainMode::Track, None, 0.0, 0.0), 0.0);
    }

    #[test]
    fn gain_db_mode_preferences_and_fallbacks() {
        let rg = ReplayGain {
            album_gain: -3.0,
            track_gain: -2.0,
            album_peak: 0.9,
            track_peak: 0.8,
        };
        assert_eq!(
            compute_gain_db(ReplayGainMode::Album, Some(&rg), 0.0, 0.0),
            -3.0
        );
        assert_eq!(
            compute_gain_db(ReplayGainMode::Track, Some(&rg), 0.0, 0.0),
            -2.0
        );

        // Fall back to the other field when the preferred one is unset.
        let only_track = ReplayGain {
            album_gain: 0.0,
            track_gain: -2.0,
            album_peak: 1.0,
            track_peak: 0.8,
        };
        assert_eq!(
            compute_gain_db(ReplayGainMode::Album, Some(&only_track), 0.0, 0.0),
            -2.0
        );
        let only_album = ReplayGain {
            album_gain: -3.0,
            track_gain: 0.0,
            album_peak: 0.9,
            track_peak: 1.0,
        };
        assert_eq!(
            compute_gain_db(ReplayGainMode::Track, Some(&only_album), 0.0, 0.0),
            -3.0
        );
    }

    #[test]
    fn gain_db_zero_tag_uses_preamp_without_tag() {
        let rg = ReplayGain::EMPTY;
        assert_eq!(
            compute_gain_db(ReplayGainMode::Track, Some(&rg), 1.5, -4.0),
            -4.0
        );
    }

    #[test]
    fn gain_db_preamp_and_peak_limiting() {
        let rg = ReplayGain {
            album_gain: 0.0,
            track_gain: 6.0,
            album_peak: 1.0,
            track_peak: 0.5,
        };
        // +6 dB tag + 1 dB preamp = 7 dB, but peak 0.5 limits to ~6.02 dB.
        let peak_db = -20.0 * 0.5f64.log10() as f32;
        let result = compute_gain_db(ReplayGainMode::Track, Some(&rg), 1.0, 0.0);
        assert!(
            (result - peak_db).abs() < 0.001,
            "result {result} peak_db {peak_db}"
        );
        assert!(result < 7.0);

        // Peak 0 disables limiting (log10(0) = -inf).
        let no_limit = ReplayGain {
            track_peak: 0.0,
            ..rg
        };
        assert_eq!(
            compute_gain_db(ReplayGainMode::Track, Some(&no_limit), 1.0, 0.0),
            7.0
        );
    }

    #[test]
    fn sample_roundtrip_all_encodings() {
        let cases: &[(PcmEncoding, f32)] = &[
            (PcmEncoding::Pcm8, 0.5),
            (PcmEncoding::Pcm8, -0.5),
            (PcmEncoding::Pcm16Le, 0.25),
            (PcmEncoding::Pcm16Be, -0.25),
            (PcmEncoding::Pcm24Le, 0.125),
            (PcmEncoding::Pcm24Be, -0.125),
            (PcmEncoding::Pcm32Le, 0.0625),
            (PcmEncoding::Pcm32Be, -0.0625),
            (PcmEncoding::F32Le, 0.3),
            (PcmEncoding::F32Be, -0.3),
        ];
        for &(encoding, sample) in cases {
            let mut buf = vec![0u8; encoding.bytes_per_sample()];
            encoding.write_sample(sample, &mut buf);
            let read = encoding.read_sample(&buf);
            let tolerance = 1.0 / (1u32 << (encoding.bytes_per_sample() * 8 - 1)) as f32;
            assert!(
                (read - sample).abs() <= tolerance * 2.0,
                "{encoding:?} sample {sample} read {read}"
            );
        }
    }

    #[test]
    fn pcm8_midpoint_and_clipping() {
        let mut buf = [0u8; 1];
        PcmEncoding::Pcm8.write_sample(0.0, &mut buf);
        assert_eq!(buf[0], 128);
        assert!((PcmEncoding::Pcm8.read_sample(&buf) - 0.0).abs() < 0.001);

        // Values beyond full scale clamp instead of wrapping.
        PcmEncoding::Pcm8.write_sample(2.0, &mut buf);
        assert_eq!(buf[0], 255);
        PcmEncoding::Pcm8.write_sample(-2.0, &mut buf);
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn pcm24_sign_extension() {
        // 0x800000 (most negative 24-bit) must read as -8388608.
        let bytes = [0x00, 0x00, 0x80];
        let sample = PcmEncoding::Pcm24Le.read_sample(&bytes);
        assert!((sample + 1.0).abs() < 0.0001, "sample {sample}");
        let bytes = [0xFF, 0xFF, 0x7F]; // max positive
        let sample = PcmEncoding::Pcm24Le.read_sample(&bytes);
        let expected = 8388607.0f32 / 8388608.0;
        assert!((sample - expected).abs() < 0.0001, "sample {sample}");
    }

    #[test]
    fn apply_gain_scales_and_clips() {
        // +6.020599913 dB ~= linear x2.
        let gain_db = 20.0 * 2.0f64.log10() as f32;
        let mut samples: Vec<f32> = vec![0.25, -0.25, 0.75, -0.75];
        let mut buffer = vec![0u8; 8];
        for (i, s) in samples.drain(..).enumerate() {
            PcmEncoding::Pcm16Le.write_sample(s, &mut buffer[i * 2..i * 2 + 2]);
        }
        apply_gain(&mut buffer, PcmEncoding::Pcm16Le, gain_db);
        let read = |i: usize| PcmEncoding::Pcm16Le.read_sample(&buffer[i * 2..i * 2 + 2]);
        assert!((read(0) - 0.5).abs() < 0.001, "read(0)={}", read(0));
        assert!((read(1) + 0.5).abs() < 0.001, "read(1)={}", read(1));
        // 0.75 * 2 clips to full scale instead of wrapping.
        assert!(read(2) >= 0.999, "read(2)={}", read(2));
        assert!(read(3) <= -0.999, "read(3)={}", read(3));
    }

    #[test]
    fn apply_gain_zero_or_infinite_is_passthrough() {
        let mut buffer = vec![1u8, 2, 3, 4, 5, 6];
        let original = buffer.clone();
        apply_gain(&mut buffer, PcmEncoding::Pcm16Le, 0.0);
        assert_eq!(buffer, original);
        apply_gain(&mut buffer, PcmEncoding::Pcm16Le, 100000.0);
        assert_eq!(buffer, original, "infinite delta must be passthrough");
    }

    #[test]
    fn apply_gain_preserves_trailing_partial_sample() {
        // 5 bytes with 16-bit samples: 2 full samples + 1 trailing byte.
        let mut buffer = vec![0u8; 5];
        PcmEncoding::Pcm16Le.write_sample(0.25, &mut buffer[0..2]);
        PcmEncoding::Pcm16Le.write_sample(-0.25, &mut buffer[2..4]);
        buffer[4] = 0xAB;
        apply_gain(
            &mut buffer,
            PcmEncoding::Pcm16Le,
            20.0 * 2.0f64.log10() as f32,
        );
        assert_eq!(buffer[4], 0xAB, "trailing byte must be preserved");
        let first = PcmEncoding::Pcm16Le.read_sample(&buffer[0..2]);
        assert!((first - 0.5).abs() < 0.001);
    }

    #[test]
    fn kotlin_round_half_towards_positive_infinity() {
        // Math.round(-1.5) = -1, unlike Rust's (-1.5).round() = -2.
        assert_eq!(kotlin_round_f32(-1.5), -1);
        assert_eq!(kotlin_round_f32(1.5), 2);
        assert_eq!(kotlin_round_f32(2.5), 3);
        assert_eq!(kotlin_round_f64(-2.5), -2);
    }
}
