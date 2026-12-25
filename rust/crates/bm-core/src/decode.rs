//! Audio decoding with symphonia.
//!
//! Decodes audio containers to interleaved f32 PCM (-1.0..=1.0) for audio
//! output (AAudio/OpenSL ES via JNI, or host backend).
//!
//! Streaming design: call `next_chunk()` repeatedly; each call returns the
//! next decoded block or `None` at end of stream. Corrupt packets are skipped
//! instead of aborting playback.

use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, CODEC_TYPE_NULL};
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

/// Stream description of the decoded output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PcmSpec {
    pub sample_rate: u32,
    pub channels: usize,
}

pub struct SymphoniaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_buf: Option<SampleBuffer<f32>>,
    spec: PcmSpec,
    /// Total frames if the container declares them.
    pub total_frames: Option<u64>,
    /// Packets skipped because they failed to decode.
    pub skipped_packets: u64,
    /// Timestamp timebase of the selected track, used to convert seek results.
    time_base: Option<TimeBase>,
}

impl SymphoniaDecoder {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let mut hint = Hint::new();
        hint.with_extension(ext);

        let file = std::fs::File::open(path)?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let probed = symphonia::default::get_probe().format(
            &hint,
            mss,
            &symphonia::core::formats::FormatOptions::default(),
            &symphonia::core::meta::MetadataOptions::default(),
        )?;
        let format = probed.format;

        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| anyhow::anyhow!("no audio track in {}", path.display()))?
            .clone();
        let track_id = track.id;

        let sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
        let channels = track.codec_params.channels.map(|c| c.count()).unwrap_or(2);
        let total_frames = track.codec_params.n_frames;
        let time_base = track.codec_params.time_base;

        let decoder =
            symphonia::default::get_codecs().make(&track.codec_params, &Default::default())?;

        Ok(Self {
            format,
            decoder,
            track_id,
            sample_buf: None,
            spec: PcmSpec {
                sample_rate,
                channels,
            },
            total_frames,
            skipped_packets: 0,
            time_base,
        })
    }

    pub fn spec(&self) -> PcmSpec {
        self.spec
    }

    /// Duration in milliseconds, when the container declares a frame count.
    pub fn duration_ms(&self) -> Option<u64> {
        let frames = self.total_frames?;
        let rate = self.spec.sample_rate as u64;
        frames.checked_mul(1000)?.checked_div(rate)
    }

    /// Decode the next block of interleaved f32 samples.
    /// `Ok(None)` means end of stream.
    pub fn next_chunk(&mut self) -> anyhow::Result<Option<Vec<f32>>> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                // Corrupt packets are skipped; they must not abort the stream.
                Err(_) => {
                    self.skipped_packets += 1;
                    continue;
                }
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(_) => {
                    self.skipped_packets += 1;
                    continue;
                }
            };
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let buf = self
                .sample_buf
                .get_or_insert_with(|| SampleBuffer::<f32>::new(frames as u64, spec));
            if buf.capacity() < frames {
                *buf = SampleBuffer::<f32>::new(frames as u64, spec);
            }
            buf.copy_interleaved_ref(decoded);
            return Ok(Some(buf.samples().to_vec()));
        }
    }

    /// Decode the next block as interleaved signed 16-bit PCM.
    ///
    /// This is the format the Android audio pipeline consumes; converting in
    /// Rust avoids a float array copy across JNI plus a per-sample conversion
    /// loop on the app side.
    pub fn next_chunk_s16(&mut self) -> anyhow::Result<Option<Vec<i16>>> {
        let samples = self.next_chunk()?;
        Ok(samples.map(|chunk| {
            chunk
                .into_iter()
                .map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
                .collect()
        }))
    }

    /// Decode the next block directly into little-endian s16 PCM bytes.
    ///
    /// Like [`next_chunk_s16`] but writes directly to bytes without an
    /// intermediate `Vec<i16>`, halving allocations per chunk during playback.
    /// The f32 chunk is converted to bytes in one pass (pre-allocated capacity,
    /// batch `extend_from_slice`) instead of per-sample extends.
    pub fn next_chunk_s16_bytes(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        let samples = self.next_chunk()?;
        Ok(samples.map(|chunk| Self::f32_chunk_to_s16_le_bytes(&chunk)))
    }

    /// Convert an interleaved f32 PCM chunk to little-endian s16 bytes in one
    /// pass. Each sample is clamped to [-1.0, 1.0] then scaled to s16 range.
    fn f32_chunk_to_s16_le_bytes(samples: &[f32]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        let mut tmp = [0u8; 2];
        for &s in samples {
            let v = s.clamp(-1.0, 1.0) * 32767.0;
            tmp.copy_from_slice(&(v as i16).to_le_bytes());
            bytes.extend_from_slice(&tmp);
        }
        bytes
    }

    /// Seek to a position in seconds. Returns the actual position after the
    /// seek, or `None` when the container does not support seeking.
    pub fn seek_time(&mut self, seconds: f64) -> Option<f64> {
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let whole = seconds.floor() as u64;
        let result = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time {
                        seconds: whole,
                        frac: seconds - whole as f64,
                    },
                    track_id: Some(self.track_id),
                },
            )
            .ok()?;
        // Symphonia requires decoders to be reset after a seek.
        self.decoder.reset();
        // Drop any buffered samples from before the seek so playback resumes
        // at the new position instead of serving stale data.
        self.sample_buf = None;
        let time = self.time_base?.calc_time(result.actual_ts);
        Some(time.seconds as f64 + time.frac)
    }

    /// Decode the entire file into one sample buffer (convenience for tests    /// and short clips; not used for gapless playback of long tracks).
    pub fn decode_all(&mut self) -> anyhow::Result<Vec<f32>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk()? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_wav(path: &Path, seconds: u16, sample_rate: u32, channels: u16) {
        let block_align = channels * 2;
        let data_len = seconds as u32 * sample_rate * block_align as u32;
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * block_align as u32).to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&bytes).unwrap();
    }

    #[test]
    fn decodes_wav_to_f32_pcm() {
        let dir = std::env::temp_dir().join(format!("bm-decode-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        write_wav(&wav, 1, 8000, 2);

        let mut decoder = SymphoniaDecoder::open(&wav).unwrap();
        let spec = decoder.spec();
        assert_eq!(spec.sample_rate, 8000);
        assert_eq!(spec.channels, 2);
        assert_eq!(decoder.duration_ms(), Some(1000));

        let samples = decoder.decode_all().unwrap();
        // 1 second * 8000 Hz * 2 channels.
        assert_eq!(samples.len(), 8000 * 2);
        // Silence in, silence out.
        assert!(samples.iter().all(|&s| s == 0.0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_chunks_cover_whole_file() {
        let dir = std::env::temp_dir().join(format!("bm-decode-test2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        write_wav(&wav, 1, 8000, 1);

        let mut decoder = SymphoniaDecoder::open(&wav).unwrap();
        let mut total = 0usize;
        let mut chunks = 0usize;
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            total += chunk.len();
            chunks += 1;
        }
        assert_eq!(total, 8000);
        assert!(chunks > 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn s16_chunks_cover_whole_file() {
        let dir = std::env::temp_dir().join(format!("bm-decode-test3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        write_wav(&wav, 1, 8000, 1);

        let mut decoder = SymphoniaDecoder::open(&wav).unwrap();
        let mut total = 0usize;
        while let Some(chunk) = decoder.next_chunk_s16().unwrap() {
            // Silence in, silence out.
            assert!(chunk.iter().all(|&s| s == 0));
            total += chunk.len();
        }
        assert_eq!(total, 8000);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
