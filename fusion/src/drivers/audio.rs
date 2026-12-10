//! Mock audio driver for FusionOS: a 16 kHz capture path and a playback queue.
//!
//! No hardware is touched and no heap is used. Capture is a deterministic
//! integer waveform: two calls with the same index produce the same samples.
//! This file contains no floating point, no `unsafe` and no panicking code.

/// Capture rate: 16 kHz, one mono 16-bit sample per tick.
pub const SAMPLE_RATE_HZ: u32 = 16_000;
/// Length of one mock capture.
pub const CAPTURE_SECONDS: u32 = 5;
/// 5 s * 16 kHz = 80_000 samples (160 KB of i16): the whole capture buffer.
pub const CAPTURE_SAMPLES: usize = 80_000;
/// One mono 16-bit PCM sample.
pub type Sample = i16;
/// Playback queue capacity: 8192 samples = 512 ms at 16 kHz.
pub const PLAYBACK_SAMPLES: usize = 8192;

/// Mock voice carrier.
const CARRIER_HZ: usize = 220;
/// Mock syllable rate: the carrier is gated on for half of each period.
const SYLLABLE_HZ: usize = 4;
const AMPLITUDE: i32 = 12_000;

/// A 220 Hz square carrier gated on and off four times a second. Pure integer
/// maths, so the mock waveform repeats exactly (period 4000 samples).
fn mock_sample(index: usize) -> Sample {
    let rate = SAMPLE_RATE_HZ as usize;
    let half = rate / 2;
    let carrier = index.saturating_mul(CARRIER_HZ) % rate;
    let syllable = index.saturating_mul(SYLLABLE_HZ) % rate;
    let voiced = if syllable < half { 1 } else { 0 };
    let sign = if carrier < half { 1 } else { -1 };
    (sign * voiced * AMPLITUDE) as Sample
}

/// Bounded queue of samples waiting to be played. Samples past capacity are
/// dropped; the oldest samples are kept.
pub struct Playback {
    buf: [Sample; PLAYBACK_SAMPLES],
    len: usize,
}

impl Playback {
    pub fn new() -> Self {
        Playback {
            buf: [0; PLAYBACK_SAMPLES],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copies as much of `pcm` as fits and returns the number of samples taken.
    pub fn enqueue(&mut self, pcm: &[Sample]) -> usize {
        let free = PLAYBACK_SAMPLES - self.len;
        let accepted = if pcm.len() < free { pcm.len() } else { free };
        let start = self.len;
        let end = start + accepted;
        self.buf[start..end].copy_from_slice(&pcm[..accepted]);
        self.len = end;
        accepted
    }

    /// Hands the queued samples to the caller and empties the queue.
    pub fn drain(&mut self) -> &[Sample] {
        let len = self.len;
        self.len = 0;
        &self.buf[..len]
    }
}

/// Mock audio device: one fixed capture buffer plus one playback queue.
pub struct AudioEngine {
    capture: [Sample; CAPTURE_SAMPLES],
    capture_len: usize,
    capturing: bool,
    playback: Playback,
}

impl AudioEngine {
    pub fn new() -> Self {
        AudioEngine {
            capture: [0; CAPTURE_SAMPLES],
            capture_len: 0,
            capturing: false,
            playback: Playback::new(),
        }
    }

    /// Mic button pressed: empty the capture buffer and arm the stream.
    pub fn press_mic(&mut self) {
        self.capture.fill(0);
        self.capture_len = 0;
        self.capturing = true;
    }

    /// Record the full 5 s mock capture and end the capture.
    pub fn record_mock(&mut self) {
        for (index, slot) in self.capture.iter_mut().enumerate() {
            *slot = mock_sample(index);
        }
        self.capture_len = CAPTURE_SAMPLES;
        self.capturing = false;
    }

    pub fn capture_len(&self) -> usize {
        self.capture_len
    }

    pub fn capture(&self) -> &[Sample] {
        &self.capture[..self.capture_len]
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing
    }

    /// Queues `pcm` for playback; returns the number of samples accepted.
    pub fn playback_enqueue(&mut self, pcm: &[Sample]) -> usize {
        self.playback.enqueue(pcm)
    }

    pub fn playback_len(&self) -> usize {
        self.playback.len()
    }

    pub fn playback_pending(&self) -> bool {
        !self.playback.is_empty()
    }

    /// Returns the queued samples and clears the queue.
    pub fn playback_drain(&mut self) -> &[Sample] {
        self.playback.drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_is_five_seconds_at_16khz() {
        assert_eq!(CAPTURE_SAMPLES, 80_000);
        assert_eq!(
            CAPTURE_SAMPLES,
            SAMPLE_RATE_HZ as usize * CAPTURE_SECONDS as usize
        );

        let mut engine = AudioEngine::new();
        engine.press_mic();
        assert!(engine.is_capturing());
        assert_eq!(engine.capture_len(), 0);

        engine.record_mock();
        assert!(!engine.is_capturing());
        assert_eq!(engine.capture_len(), CAPTURE_SAMPLES);
        assert_eq!(engine.capture().len(), CAPTURE_SAMPLES);
        assert!(engine.capture().iter().any(|s| *s != 0));
        assert!(engine.capture().iter().any(|s| *s < 0));
    }

    #[test]
    fn two_captures_are_identical() {
        let mut a = AudioEngine::new();
        let mut b = AudioEngine::new();
        a.press_mic();
        b.press_mic();
        a.record_mock();
        b.record_mock();
        assert_eq!(a.capture(), b.capture());

        // A second capture on the same engine repeats exactly as well.
        a.press_mic();
        assert_eq!(a.capture_len(), 0);
        a.record_mock();
        assert_eq!(a.capture(), b.capture());

        // The waveform itself is periodic with period 4000 samples.
        assert_eq!(mock_sample(17), mock_sample(17 + 4000));
        assert_eq!(mock_sample(0), 12_000);
        assert_eq!(mock_sample(3000), 0);
    }

    #[test]
    fn enqueue_then_drain_returns_audio() {
        let mut engine = AudioEngine::new();
        let pcm = [1i16, -1, 2, -2];
        assert_eq!(engine.playback_enqueue(&pcm), 4);
        assert!(engine.playback_pending());
        assert_eq!(engine.playback_len(), 4);

        let played = engine.playback_drain();
        assert_eq!(played, &pcm[..]);
        assert!(!engine.playback_pending());
        assert_eq!(engine.playback_len(), 0);
        assert!(engine.playback_drain().is_empty());
    }

    #[test]
    fn playback_is_bounded_and_keeps_the_oldest_samples() {
        let mut engine = AudioEngine::new();
        let chunk = [7i16; 4096];
        assert_eq!(engine.playback_enqueue(&chunk), 4096);
        assert_eq!(engine.playback_enqueue(&chunk), 4096);
        assert_eq!(engine.playback_len(), PLAYBACK_SAMPLES);
        assert_eq!(engine.playback_enqueue(&[9i16; 16]), 0);
        assert_eq!(engine.playback_drain().len(), PLAYBACK_SAMPLES);
    }
}