//! Mock speech-to-text: the drop-in seam for a real on-device ASR model.
//!
//! This is **not** a Whisper-tiny port and runs no inference. `MockTranscriber`
//! reads no weights and no microphone: it takes the mean absolute amplitude of
//! the PCM buffer, maps it onto one of five fixed phrases, and therefore turns
//! identical samples into identical text every time. A real model is added by
//! writing another [`Transcriber`] impl; nothing else in the voice path has to
//! change.

use crate::agent::text::TextBuf;
use crate::drivers::audio::Sample;

/// Widest transcript one call can produce.
pub const TRANSCRIPT_BYTES: usize = 256;

/// Placeholder transcripts ordered by input energy. The `[mock stt]` prefix
/// keeps them distinguishable from anything a real model would emit.
const PHRASES: [&str; 5] = [
    "[mock stt] silence",
    "[mock stt] quiet speech",
    "[mock stt] normal speech",
    "[mock stt] loud speech",
    "[mock stt] shouting",
];

/// Mean absolute sample amplitude, integer only: 0 for silence, 32767 at full
/// scale.
fn mean_amplitude(pcm: &[Sample]) -> u32 {
    if pcm.is_empty() {
        return 0;
    }
    let mut sum: u64 = 0;
    for sample in pcm {
        sum += (*sample as i32).unsigned_abs() as u64;
    }
    (sum / pcm.len() as u64) as u32
}

/// Energy bucket over `PHRASES`: one step per 1/512 of full scale.
fn bucket(mean: u32) -> usize {
    let index = (mean / 512) as usize;
    if index < PHRASES.len() { index } else { PHRASES.len() - 1 }
}

pub trait Transcriber {
    fn transcribe(&self, pcm: &[Sample]) -> TextBuf<TRANSCRIPT_BYTES>;
}

/// Placeholder transcriber: deterministic energy bucketing, no model.
pub struct MockTranscriber;

impl Transcriber for MockTranscriber {
    fn transcribe(&self, pcm: &[Sample]) -> TextBuf<TRANSCRIPT_BYTES> {
        let mut text = TextBuf::new();
        text.push_str(PHRASES[bucket(mean_amplitude(pcm))]);
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::audio::{AudioEngine, CAPTURE_SAMPLES, SAMPLE_RATE_HZ};

    #[test]
    fn same_pcm_yields_the_same_text_twice() {
        let mut engine = AudioEngine::new();
        engine.press_mic();
        engine.record_mock();
        let first = MockTranscriber.transcribe(engine.capture());
        let second = MockTranscriber.transcribe(engine.capture());
        assert_eq!(first.as_str(), second.as_str());
        assert_eq!(first.len(), second.len());
        assert!(first.as_str().starts_with("[mock stt]"));
    }

    #[test]
    fn the_capture_is_five_seconds_at_16khz() {
        assert_eq!(CAPTURE_SAMPLES, SAMPLE_RATE_HZ as usize * 5);
        let mut engine = AudioEngine::new();
        engine.press_mic();
        engine.record_mock();
        assert_eq!(engine.capture().len(), CAPTURE_SAMPLES);
        assert!(!MockTranscriber.transcribe(engine.capture()).is_empty());
    }

    #[test]
    fn empty_pcm_is_handled_without_panic() {
        let text = MockTranscriber.transcribe(&[]);
        assert_eq!(text.as_str(), PHRASES[0]);
        assert_eq!(text.as_str(), "[mock stt] silence");
    }

    #[test]
    fn energy_selects_the_bucket() {
        assert_eq!(MockTranscriber.transcribe(&[0; 16]).as_str(), PHRASES[0]);
        assert_eq!(MockTranscriber.transcribe(&[600; 16]).as_str(), PHRASES[1]);
        assert_eq!(MockTranscriber.transcribe(&[2_000; 16]).as_str(), PHRASES[3]);
        assert_eq!(MockTranscriber.transcribe(&[32_000; 16]).as_str(), PHRASES[4]);
        assert_eq!(MockTranscriber.transcribe(&[-32_768; 16]).as_str(), PHRASES[4]);
    }

    #[test]
    fn transcript_always_fits_the_buffer() {
        let text = MockTranscriber.transcribe(&[1_000; 64]);
        assert!(text.len() < TRANSCRIPT_BYTES);
    }
}