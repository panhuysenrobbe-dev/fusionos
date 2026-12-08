//! Mock text-to-speech: deterministic integer tones, no audio hardware.
//!
//! [`MockTts`] is the placeholder behind [`SpeechSynthesizer`]. It renders each
//! input character as one short square-wave blip and stops at the buffer
//! capacity; no floats, no weights, no I/O. A real vocoder replaces it by
//! implementing the same trait.

use crate::drivers::audio::{Sample, SAMPLE_RATE_HZ};

/// Capacity of one synthesized utterance: 4096 samples = 256 ms at 16 kHz.
pub const MAX_SAMPLES: usize = 4096;
/// Samples rendered per input character: 64 = 4 ms per character.
pub const SAMPLES_PER_CHAR: usize = 64;
/// Mock voice amplitude, well inside `i16`.
const AMPLITUDE: i16 = 8_000;

pub trait SpeechSynthesizer {
    fn synthesize(&self, text: &str) -> MockAudioBuffer;
}

/// Fixed-capacity PCM buffer produced by the mock engine.
pub struct MockAudioBuffer {
    data: [i16; MAX_SAMPLES],
    len: usize,
}

impl MockAudioBuffer {
    pub fn new() -> Self {
        Self { data: [0; MAX_SAMPLES], len: 0 }
    }

    pub fn as_slice(&self) -> &[Sample] {
        &self.data[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Square wave for character `char_index`: 440 Hz on even characters, 660 Hz
/// on odd ones, so the waveform depends on the text and not just its length.
fn tone(index: usize, char_index: usize) -> Sample {
    let hz = if char_index % 2 == 0 { 440 } else { 660 };
    let half_period = SAMPLE_RATE_HZ as usize / (2 * hz);
    if half_period == 0 {
        return 0;
    }
    if (index / half_period) % 2 == 0 { AMPLITUDE } else { -AMPLITUDE }
}

/// Placeholder synthesizer: one tone blip per character.
pub struct MockTts;

impl SpeechSynthesizer for MockTts {
    fn synthesize(&self, text: &str) -> MockAudioBuffer {
        let len = text
            .chars()
            .count()
            .saturating_mul(SAMPLES_PER_CHAR)
            .min(MAX_SAMPLES);
        let mut buffer = MockAudioBuffer::new();
        for index in 0..len {
            buffer.data[index] = tone(index, index / SAMPLES_PER_CHAR);
        }
        buffer.len = len;
        buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_empty_text_produces_non_empty_audio() {
        let audio = MockTts.synthesize("hello fusion");
        assert!(!audio.is_empty());
        assert_eq!(audio.len(), "hello fusion".chars().count() * SAMPLES_PER_CHAR);
        assert_eq!(audio.as_slice().len(), audio.len());
        assert!(audio.as_slice().iter().any(|s| *s > 0));
        assert!(audio.as_slice().iter().any(|s| *s < 0));
    }

    #[test]
    fn same_text_produces_the_same_waveform() {
        let a = MockTts.synthesize("[mock stt] silence");
        let b = MockTts.synthesize("[mock stt] silence");
        assert_eq!(a.as_slice(), b.as_slice());
    }

    #[test]
    fn longer_text_produces_longer_audio() {
        let short = MockTts.synthesize("hi");
        let long = MockTts.synthesize("a much longer sentence to speak aloud");
        assert!(long.len() > short.len());
        assert!(short.as_slice() != long.as_slice()[..short.len()]);
    }

    #[test]
    fn empty_text_produces_no_audio() {
        let audio = MockTts.synthesize("");
        assert!(audio.is_empty());
        assert_eq!(audio.len(), 0);
        assert!(audio.as_slice().is_empty());
    }

    #[test]
    fn output_is_clamped_to_the_buffer_capacity() {
        let text = "0123456789012345678901234567890123456789012345678901234567890123456789012345678901";
        let audio = MockTts.synthesize(text);
        assert_eq!(audio.len(), MAX_SAMPLES);
        assert_eq!(audio.as_slice().len(), MAX_SAMPLES);
    }
}