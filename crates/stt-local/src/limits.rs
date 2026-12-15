//! How long whisper.cpp may take on one recording, and the windows a long one is read in
//! (spec 0216). Plain arithmetic, so it is tested without the model.

use std::ops::Range;
use std::time::Duration;

use crate::audio::{SAMPLE_RATE, samples_in};

/// The time a transcription may take: a base, plus a share of the sound's length, never more than
/// a ceiling. A run past it ends with 504 instead of holding the one transcription slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeLimit {
    /// Allowed whatever the length (model warm-up, the first window).
    pub base: Duration,
    /// Seconds of work allowed per second of sound.
    pub per_audio_second: f64,
    /// The most any one recording may take.
    pub ceiling: Duration,
}

impl Default for TimeLimit {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(30),
            per_audio_second: 1.5,
            ceiling: Duration::from_secs(30 * 60),
        }
    }
}

impl TimeLimit {
    /// The time allowed for `audio` of sound.
    pub fn for_audio(&self, audio: Duration) -> Duration {
        let share = audio.as_secs_f64() * self.per_audio_second.max(0.0);
        let share = if share.is_finite() {
            Duration::try_from_secs_f64(share).unwrap_or(self.ceiling)
        } else {
            self.ceiling
        };
        self.base.saturating_add(share).min(self.ceiling)
    }

    /// The time allowed for this many 16 kHz samples.
    pub fn for_samples(&self, samples: usize) -> Duration {
        self.for_audio(duration_of(samples))
    }
}

/// The length of this many 16 kHz samples.
pub fn duration_of(samples: usize) -> Duration {
    Duration::from_millis(
        u64::try_from(samples)
            .unwrap_or(u64::MAX)
            .saturating_mul(1000)
            / u64::from(SAMPLE_RATE),
    )
}

/// `samples` cut into windows of `window` of sound, in order, covering every sample once. A last
/// window shorter than a fifth of a window is joined to the one before it, so whisper is never
/// given a scrap. An empty input gives no windows.
pub fn windows(samples: usize, window: Duration) -> Vec<Range<usize>> {
    let step = samples_in(window).max(SAMPLE_RATE as usize);
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while at < samples {
        let end = (at + step).min(samples);
        out.push(at..end);
        at = end;
    }
    if out.len() > 1
        && let Some(last) = out.last()
        && last.len() < step / 5
    {
        let end = last.end;
        out.pop();
        if let Some(prev) = out.last_mut() {
            prev.end = end;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_limit_is_proportional_with_a_ceiling() {
        let limit = TimeLimit::default();
        assert_eq!(limit.for_audio(Duration::ZERO), Duration::from_secs(30));
        assert_eq!(
            limit.for_audio(Duration::from_secs(60)),
            Duration::from_secs(120)
        );
        assert_eq!(
            limit.for_audio(Duration::from_secs(600)),
            Duration::from_secs(930)
        );
        // Ten hours of sound still ends within the ceiling.
        assert_eq!(
            limit.for_audio(Duration::from_secs(36_000)),
            Duration::from_secs(1800)
        );
        assert_eq!(
            limit.for_samples(16_000 * 60),
            limit.for_audio(Duration::from_secs(60))
        );
        let odd = TimeLimit {
            per_audio_second: f64::INFINITY,
            ..TimeLimit::default()
        };
        assert_eq!(odd.for_audio(Duration::from_secs(1)), odd.ceiling);
    }

    #[test]
    fn windows_cover_the_audio() {
        let w = Duration::from_secs(120);
        let step = 16_000 * 120;
        assert!(windows(0, w).is_empty());
        assert_eq!(windows(100, w), vec![0..100]);
        assert_eq!(windows(step, w), vec![0..step]);
        assert_eq!(windows(step * 2 + 5, w), vec![0..step, step..step * 2 + 5]);
        let long = step * 3 + step / 2;
        let ws = windows(long, w);
        assert_eq!(ws.len(), 4);
        assert_eq!(ws.first().map(|r| r.start), Some(0));
        assert_eq!(ws.last().map(|r| r.end), Some(long));
        for pair in ws.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert_eq!(duration_of(16_000 * 3), Duration::from_secs(3));
    }
}
