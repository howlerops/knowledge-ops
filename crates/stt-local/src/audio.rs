//! Audio into what whisper.cpp reads: 16 kHz mono `f32` samples in `[-1, 1]`.
//!
//! WAV is read here (PCM 8, 16, 24 or 32-bit integer, or 32-bit float, any rate and channel
//! count; the page's recorder sends 16 kHz mono 16-bit, which needs no resampling). Any other
//! container is decoded by `ffmpeg`, fed on stdin and read from stdout as `s16le` 16 kHz mono,
//! under a timeout: no audio is ever written to disk. Without `ffmpeg` such audio is refused
//! with [`AudioError::NoDecoder`].

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The sample rate whisper.cpp expects.
pub const SAMPLE_RATE: u32 = 16_000;

/// The most stderr kept from `ffmpeg` for an error message.
const STDERR_KEEP: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    /// Not a RIFF/WAVE file.
    #[error("not a WAV file")]
    NotWav,
    /// A WAV whose sample format this reader does not take (it is then given to `ffmpeg`).
    #[error("unsupported WAV sample format: {0}")]
    UnsupportedWav(String),
    #[error("malformed WAV: {0}")]
    Malformed(String),
    /// A container other than WAV and no `ffmpeg` on this server.
    #[error("audio type `{0}` needs ffmpeg, which is not installed on this server")]
    NoDecoder(String),
    #[error("ffmpeg could not decode the audio: {0}")]
    Decoder(String),
    #[error("decoding the audio took longer than {0:?}")]
    TimedOut(Duration),
    /// More sound than may be decoded at once (spec 0216); long recordings are read in parts.
    #[error("the audio is longer than {0:?}, the most decoded at once")]
    TooLong(Duration),
}

/// A WAV file's samples, interleaved, as `f32`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The base of a MIME type, lower case, without parameters (`audio/webm;codecs=opus` ->
/// `audio/webm`).
pub fn base_mime(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Whether `mime` names a WAV file.
pub fn is_wav_mime(mime: &str) -> bool {
    matches!(
        base_mime(mime).as_str(),
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave"
    )
}

/// Reads a RIFF/WAVE file.
pub fn parse_wav(bytes: &[u8]) -> Result<Wav, AudioError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::NotWav);
    }
    let mut at = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32_at(bytes, at + 4).unwrap_or(0) as usize;
        let start = at + 8;
        // A streaming writer may leave the size unknown (0 or 0xFFFFFFFF): the rest is the chunk.
        let end = start.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " => {
                let chunk = &bytes[start..end];
                let mut format =
                    u16_at(chunk, 0).ok_or(AudioError::Malformed("short fmt chunk".into()))?;
                let channels =
                    u16_at(chunk, 2).ok_or(AudioError::Malformed("short fmt chunk".into()))?;
                let rate =
                    u32_at(chunk, 4).ok_or(AudioError::Malformed("short fmt chunk".into()))?;
                let bits =
                    u16_at(chunk, 14).ok_or(AudioError::Malformed("short fmt chunk".into()))?;
                if format == 0xFFFE {
                    // WAVE_FORMAT_EXTENSIBLE: the real format is the start of the sub-format GUID.
                    format = u16_at(chunk, 24)
                        .ok_or(AudioError::Malformed("short extensible fmt chunk".into()))?;
                }
                fmt = Some((format, channels, rate, bits));
            }
            b"data" => {
                let size = if size == 0 || size == 0xFFFF_FFFF {
                    bytes.len() - start
                } else {
                    end - start
                };
                data = Some(&bytes[start..start + size]);
                break;
            }
            _ => {}
        }
        // Chunks are padded to an even length.
        at = start.saturating_add(size).saturating_add(size & 1);
    }
    let (format, channels, rate, bits) = fmt.ok_or(AudioError::Malformed("no fmt chunk".into()))?;
    let data = data.ok_or(AudioError::Malformed("no data chunk".into()))?;
    if channels == 0 || rate == 0 {
        return Err(AudioError::Malformed("zero channels or rate".into()));
    }
    let samples: Vec<f32> = match (format, bits) {
        (1, 8) => data
            .iter()
            .map(|&b| (f32::from(b) - 128.0) / 128.0)
            .collect(),
        (1, 16) => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| f32::from(i16::from_le_bytes(c)) / 32768.0)
            .collect(),
        (1, 24) => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[a, b, c]| (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (1, 32) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| i32::from_le_bytes(c) as f32 / 2_147_483_648.0)
            .collect(),
        (3, 32) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| f32::from_le_bytes(c).clamp(-1.0, 1.0))
            .collect(),
        (f, b) => {
            return Err(AudioError::UnsupportedWav(format!("format {f}, {b} bits")));
        }
    };
    Ok(Wav {
        rate,
        channels,
        samples,
    })
}

/// The average of each frame's channels.
pub fn downmix(samples: &[f32], channels: u16) -> Vec<f32> {
    let n = usize::from(channels.max(1));
    if n == 1 {
        return samples.to_vec();
    }
    samples
        .chunks_exact(n)
        .map(|frame| frame.iter().sum::<f32>() / n as f32)
        .collect()
}

/// Mono samples from rate `from` to rate `to`. Downsampling averages the input over each output
/// sample's span (a box filter, which keeps most of what would alias out of the speech band);
/// upsampling interpolates linearly.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() || from == 0 || to == 0 {
        return input.to_vec();
    }
    let out_len = ((input.len() as u64 * u64::from(to)) / u64::from(from)) as usize;
    let ratio = f64::from(from) / f64::from(to);
    let mut out = Vec::with_capacity(out_len);
    if from > to {
        for i in 0..out_len {
            let start = ((i as f64 * ratio) as usize).min(input.len() - 1);
            let end = (((i + 1) as f64 * ratio) as usize).clamp(start + 1, input.len());
            let span = &input[start..end];
            out.push(span.iter().sum::<f32>() / span.len() as f32);
        }
    } else {
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let j = pos as usize;
            let frac = (pos - j as f64) as f32;
            let a = input[j.min(input.len() - 1)];
            let b = input[(j + 1).min(input.len() - 1)];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

/// A WAV file as 16 kHz mono samples.
pub fn wav_to_pcm16k(bytes: &[u8]) -> Result<Vec<f32>, AudioError> {
    let wav = parse_wav(bytes)?;
    let mono = downmix(&wav.samples, wav.channels);
    Ok(resample(&mono, wav.rate, SAMPLE_RATE))
}

/// Signed 16-bit little-endian samples as `f32`.
pub fn s16le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| f32::from(i16::from_le_bytes(c)) / 32768.0)
        .collect()
}

/// `ffmpeg` on `PATH`, if there is one.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("ffmpeg"))
        .find(|p| p.is_file())
}

/// Decodes any container `ffmpeg` reads into 16 kHz mono samples, through pipes only. The child
/// is killed when the timeout passes (or when this future is dropped).
pub async fn ffmpeg_decode(
    ffmpeg: &Path,
    audio: &[u8],
    timeout: Duration,
) -> Result<Vec<f32>, AudioError> {
    ffmpeg_decode_capped(ffmpeg, audio, timeout, None).await
}

/// The number of 16 kHz mono samples in `d`.
pub fn samples_in(d: Duration) -> usize {
    usize::try_from(d.as_millis().saturating_mul(u128::from(SAMPLE_RATE)) / 1000)
        .unwrap_or(usize::MAX)
}

/// [`ffmpeg_decode`] that stops reading, and kills `ffmpeg`, once more than `max` of sound has
/// come out: [`AudioError::TooLong`]. Only `max` of sound is ever held, as 16-bit samples.
pub async fn ffmpeg_decode_capped(
    ffmpeg: &Path,
    audio: &[u8],
    timeout: Duration,
    max: Option<Duration>,
) -> Result<Vec<f32>, AudioError> {
    let cap_bytes = max.map(|m| samples_in(m).saturating_mul(2));
    let mut child = tokio::process::Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-vn",
            "-f",
            "s16le",
            "-acodec",
            "pcm_s16le",
            "-ac",
            "1",
            "-ar",
            "16000",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AudioError::Decoder(format!("cannot run ffmpeg: {e}")))?;
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(AudioError::Decoder("ffmpeg pipes are missing".into()));
    };
    let input = audio.to_vec();
    let work = async move {
        // Written while stdout is read: a full pipe on either side would otherwise stall both.
        let write = async move {
            // A decoder that stops reading early (it has what it needs) closes the pipe: fine.
            let _ = stdin.write_all(&input).await;
            drop(stdin);
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let child_ref = &mut child;
        let read = async {
            match cap_bytes {
                None => stdout.read_to_end(&mut out).await.map(|_| false),
                Some(cap) => {
                    // At most one byte past the cap is read: then it is too long, and the
                    // decoder is stopped (else it would wait on a full pipe until the timeout).
                    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
                    let mut bounded = (&mut stdout).take(limit);
                    let read = bounded.read_to_end(&mut out).await;
                    let too_long = out.len() > cap;
                    if too_long {
                        let _ = child_ref.start_kill();
                    }
                    read.map(|_| too_long)
                }
            }
        };
        let read_err = stderr.read_to_end(&mut err);
        let ((), read, _) = tokio::join!(write, read, read_err);
        let too_long =
            read.map_err(|e| AudioError::Decoder(format!("reading ffmpeg's output: {e}")))?;
        if too_long && let Some(max) = max {
            let _ = child.wait().await;
            return Err(AudioError::TooLong(max));
        }
        let status = child
            .wait()
            .await
            .map_err(|e| AudioError::Decoder(format!("waiting for ffmpeg: {e}")))?;
        if !status.success() {
            let mut msg = String::from_utf8_lossy(&err).trim().to_owned();
            msg.truncate(STDERR_KEEP);
            return Err(AudioError::Decoder(if msg.is_empty() {
                format!("ffmpeg exited with {status}")
            } else {
                msg
            }));
        }
        Ok(s16le_to_f32(&out))
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| AudioError::TimedOut(timeout))?
}

/// Any accepted audio as 16 kHz mono samples: WAV read here, the rest through `ffmpeg` (`None`:
/// none on this server, so only WAV is taken). A WAV in a sample format this reader does not take
/// also goes to `ffmpeg`.
pub async fn to_pcm16k(
    audio: &[u8],
    mime: &str,
    ffmpeg: Option<&Path>,
    timeout: Duration,
) -> Result<Vec<f32>, AudioError> {
    let looks_wav = audio.len() >= 12 && &audio[0..4] == b"RIFF" && &audio[8..12] == b"WAVE";
    if is_wav_mime(mime) || looks_wav {
        match wav_to_pcm16k(audio) {
            Err(AudioError::UnsupportedWav(f)) => match ffmpeg {
                Some(ff) => ffmpeg_decode(ff, audio, timeout).await,
                None => Err(AudioError::UnsupportedWav(f)),
            },
            other => other,
        }
    } else {
        match ffmpeg {
            Some(ff) => ffmpeg_decode(ff, audio, timeout).await,
            None => Err(AudioError::NoDecoder(base_mime(mime))),
        }
    }
}

/// [`to_pcm16k`] that refuses more than `max` of sound ([`AudioError::TooLong`]): `ffmpeg`'s
/// output is read no further than that, and a WAV longer than that is not converted.
pub async fn to_pcm16k_capped(
    audio: &[u8],
    mime: &str,
    ffmpeg: Option<&Path>,
    timeout: Duration,
    max: Duration,
) -> Result<Vec<f32>, AudioError> {
    let looks_wav = audio.len() >= 12 && &audio[0..4] == b"RIFF" && &audio[8..12] == b"WAVE";
    if is_wav_mime(mime) || looks_wav {
        if let Some(d) = wav_duration(audio)
            && d > max
        {
            return Err(AudioError::TooLong(max));
        }
        match wav_to_pcm16k(audio) {
            Err(AudioError::UnsupportedWav(f)) => match ffmpeg {
                Some(ff) => ffmpeg_decode_capped(ff, audio, timeout, Some(max)).await,
                None => Err(AudioError::UnsupportedWav(f)),
            },
            Ok(pcm) if pcm.len() > samples_in(max) => Err(AudioError::TooLong(max)),
            other => other,
        }
    } else {
        match ffmpeg {
            Some(ff) => ffmpeg_decode_capped(ff, audio, timeout, Some(max)).await,
            None => Err(AudioError::NoDecoder(base_mime(mime))),
        }
    }
}

/// The length of a WAV file from its header (`None` when the header does not say).
fn wav_duration(bytes: &[u8]) -> Option<Duration> {
    let wav = parse_wav_header(bytes)?;
    let per_second = u64::from(wav.0)
        .checked_mul(u64::from(wav.1))?
        .checked_mul(u64::from(wav.2 / 8).max(1))?;
    (per_second > 0).then(|| Duration::from_secs_f64(wav.3 as f64 / per_second as f64))
}

/// Rate, channels, bits per sample and data bytes of a WAV, from its chunks (no samples read).
fn parse_wav_header(bytes: &[u8]) -> Option<(u32, u16, u16, u64)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let mut fmt = None;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32_at(bytes, at + 4)? as usize;
        let start = at + 8;
        match id {
            b"fmt " => {
                let chunk = bytes.get(start..start.saturating_add(size).min(bytes.len()))?;
                fmt = Some((u16_at(chunk, 2)?, u32_at(chunk, 4)?, u16_at(chunk, 14)?));
            }
            b"data" => {
                let (channels, rate, bits) = fmt?;
                let len = if size == 0 || size == 0xFFFF_FFFF {
                    bytes.len() - start
                } else {
                    size.min(bytes.len() - start)
                };
                return Some((rate, channels, bits, len as u64));
            }
            _ => {}
        }
        at = start.saturating_add(size).saturating_add(size & 1);
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A WAV file of 16-bit samples.
    fn wav16(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        wav16_with(rate, channels, samples, true)
    }

    /// `odd_chunk`: an unknown chunk of odd length before the data, which this reader must skip
    /// (ffmpeg refuses a `LIST` chunk that short, so its test leaves it out).
    fn wav16_with(rate: u32, channels: u16, samples: &[i16], odd_chunk: bool) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        b.extend_from_slice(&(channels * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        if odd_chunk {
            b.extend_from_slice(b"junk");
            b.extend_from_slice(&3u32.to_le_bytes());
            b.extend_from_slice(&[1, 2, 3, 0]);
        }
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    #[test]
    fn reads_16k_mono_pcm_unchanged() {
        let bytes = wav16(16_000, 1, &[0, 16384, -16384, 32767, -32768]);
        let pcm = wav_to_pcm16k(&bytes).unwrap();
        assert_eq!(pcm, vec![0.0, 0.5, -0.5, 32767.0 / 32768.0, -1.0]);
    }

    #[test]
    fn downmixes_stereo_and_resamples_48k_to_16k() {
        // One second of a 440 Hz tone at 48 kHz in both channels, the right one at half volume.
        let n = 48_000;
        let mut samples = Vec::with_capacity(n * 2);
        for i in 0..n {
            let v = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
            samples.push((v * 20_000.0) as i16);
            samples.push((v * 10_000.0) as i16);
        }
        let pcm = wav_to_pcm16k(&wav16(48_000, 2, &samples)).unwrap();
        assert_eq!(pcm.len(), 16_000);
        // The tone survives: its peak is the mean of the two channels (15000 / 32768), less a
        // little for the averaging over three input samples.
        let peak = pcm.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let expected = 15_000.0 / 32_768.0;
        assert!(
            peak > expected * 0.95 && peak <= expected * 1.01,
            "peak {peak}"
        );
    }

    #[test]
    fn upsamples_8k_to_16k() {
        let pcm = wav_to_pcm16k(&wav16(8_000, 1, &[0, 16384, 0, -16384])).unwrap();
        assert_eq!(pcm.len(), 8);
        assert_eq!(pcm[0], 0.0);
        assert!((pcm[1] - 0.25).abs() < 1e-6);
        assert!((pcm[2] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn refuses_what_is_not_a_wav() {
        assert_eq!(wav_to_pcm16k(b"OggS....").unwrap_err(), AudioError::NotWav);
        let mut b = wav16(16_000, 1, &[1, 2]);
        b.truncate(30);
        assert!(matches!(
            wav_to_pcm16k(&b).unwrap_err(),
            AudioError::Malformed(_)
        ));
    }

    #[test]
    fn a_wav_with_unknown_data_size_reads_to_the_end() {
        let mut b = wav16(16_000, 1, &[100, 200, 300]);
        let at = b.len() - 6 - 4;
        b[at..at + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(wav_to_pcm16k(&b).unwrap().len(), 3);
    }

    #[tokio::test]
    async fn other_containers_need_ffmpeg() {
        let err = to_pcm16k(
            b"OggS",
            "audio/ogg;codecs=opus",
            None,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err, AudioError::NoDecoder("audio/ogg".into()));
    }

    #[tokio::test]
    async fn ffmpeg_decodes_from_pipes_when_installed() {
        let Some(ff) = find_ffmpeg() else {
            println!("SKIPPED: no ffmpeg on PATH");
            return;
        };
        // One second of 22.05 kHz stereo, decoded and resampled by ffmpeg.
        let n = 22_050;
        let samples: Vec<i16> = (0..n * 2).map(|i| ((i % 100) * 100) as i16).collect();
        let bytes = wav16_with(22_050, 2, &samples, false);
        let pcm = ffmpeg_decode(&ff, &bytes, Duration::from_secs(20))
            .await
            .unwrap();
        // One second, give or take ffmpeg's resampler edges.
        assert!((15_900..=16_100).contains(&pcm.len()), "{}", pcm.len());
        let err = ffmpeg_decode(&ff, b"not audio at all", Duration::from_secs(20))
            .await
            .unwrap_err();
        assert!(matches!(err, AudioError::Decoder(_)), "{err:?}");
    }

    #[tokio::test]
    async fn decoding_stops_at_the_cap() {
        // Three seconds of WAV against a two second cap: refused without converting it.
        let three = vec![100i16; 48_000];
        let bytes = wav16(16_000, 1, &three);
        let err = to_pcm16k_capped(
            &bytes,
            "audio/wav",
            None,
            Duration::from_secs(5),
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(err, AudioError::TooLong(Duration::from_secs(2)));
        // Under the cap it reads as before.
        let pcm = to_pcm16k_capped(
            &bytes,
            "audio/wav",
            None,
            Duration::from_secs(5),
            Duration::from_secs(4),
        )
        .await
        .unwrap();
        assert_eq!(pcm.len(), 48_000);
        assert_eq!(samples_in(Duration::from_millis(1500)), 24_000);

        let Some(ff) = find_ffmpeg() else {
            println!("SKIPPED: no ffmpeg on PATH for the piped half");
            return;
        };
        // Through ffmpeg: its output is read only up to the cap, then it is stopped.
        let samples: Vec<i16> = (0..22_050 * 6).map(|i| ((i % 100) * 100) as i16).collect();
        let long = wav16_with(22_050, 1, &samples, false);
        let started = std::time::Instant::now();
        let err = ffmpeg_decode_capped(
            &ff,
            &long,
            Duration::from_secs(20),
            Some(Duration::from_secs(2)),
        )
        .await
        .unwrap_err();
        assert_eq!(err, AudioError::TooLong(Duration::from_secs(2)));
        assert!(started.elapsed() < Duration::from_secs(15));
        let fine = ffmpeg_decode_capped(
            &ff,
            &long,
            Duration::from_secs(20),
            Some(Duration::from_secs(10)),
        )
        .await
        .unwrap();
        assert!((95_000..=97_000).contains(&fine.len()), "{}", fine.len());
    }
}
