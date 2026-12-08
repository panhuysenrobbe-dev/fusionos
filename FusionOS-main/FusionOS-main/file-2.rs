//! Mock voice input for the "Ask FusionOS" prompt field.
//!
//! Chains the mock pieces: mic press -> 5 s simulated capture -> mock
//! transcript appended to the prompt field state -> AI response text -> mock
//! PCM -> playback queue. No hardware, no allocation, no inference: the
//! transcript and the audio are deterministic placeholders, not speech.
//!
//! The prompt text is mirrored in a bounded [`TextBuf`] owned by [`Voice`] so
//! this module stays independent of the shell's own prompt buffer; a shell or
//! agent-UI call site copies [`Voice::prompt`] into its field after
//! [`Voice::submit_voice`].

#![allow(dead_code)]

use crate::agent::stt::{MockTranscriber, Transcriber};
use crate::agent::text::TextBuf;
use crate::agent::tts::{MockTts, SpeechSynthesizer};
use crate::drivers::audio::{AudioEngine, Sample};

/// Prompt field capacity in bytes; matches the shell's submit buffer size.
pub const PROMPT_BYTES: usize = 512;

/// One voice session: capture/playback engine plus the prompt field state.
pub struct Voice {
    engine: AudioEngine,
    prompt: TextBuf<PROMPT_BYTES>,
    redraw: bool,
    playback_requests: u32,
}

impl Voice {
    pub fn new() -> Self {
        Self {
            engine: AudioEngine::new(),
            prompt: TextBuf::new(),
            redraw: false,
            playback_requests: 0,
        }
    }

    /// Mic button pressed: buffer exactly 5 s of simulated 16 kHz audio.
    pub fn mic_press(&mut self) {
        self.engine.press_mic();
        self.engine.record_mock();
    }

    /// Transcribe the buffered capture and append it to the prompt field.
    /// False when nothing was captured or the field has no room left.
    pub fn submit_voice(&mut self) -> bool {
        if self.engine.capture_len() == 0 {
            return false;
        }
        let transcript = MockTranscriber.transcribe(self.engine.capture());
        if !self.prompt.push_str(transcript.as_str()) {
            return false;
        }
        self.redraw = true;
        true
    }

    /// Speak an AI response: synthesize mock PCM and queue it for playback.
    /// Returns the number of samples the playback queue accepted.
    pub fn on_response(&mut self, text: &str) -> usize {
        let audio = MockTts.synthesize(text);
        let accepted = self.engine.playback_enqueue(audio.as_slice());
        self.playback_requests = self.playback_requests.saturating_add(1);
        accepted
    }

    pub fn prompt(&self) -> &str {
        self.prompt.as_str()
    }

    pub fn prompt_needs_redraw(&self) -> bool {
        self.redraw
    }

    pub fn clear_redraw(&mut self) {
        self.redraw = false;
    }

    pub fn playback_requests(&self) -> u32 {
        self.playback_requests
    }

    pub fn playback_len(&self) -> usize {
        self.engine.playback_len()
    }

    pub fn playback_drain(&mut self) -> &[Sample] {
        self.engine.playback_drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::audio::CAPTURE_SAMPLES;

    #[test]
    fn mic_press_records_five_seconds_and_fills_the_prompt_field() {
        let mut voice = Voice::new();
        assert!(voice.prompt().is_empty());
        assert!(!voice.submit_voice());

        voice.mic_press();
        assert_eq!(voice.engine.capture_len(), CAPTURE_SAMPLES);
        let transcript = MockTranscriber.transcribe(voice.engine.capture());

        assert!(voice.submit_voice());
        assert!(!voice.prompt().is_empty());
        assert!(voice.prompt().contains(transcript.as_str()));
        assert!(voice.prompt_needs_redraw());
    }

    #[test]
    fn response_is_queued_for_playback_with_non_empty_audio() {
        let mut voice = Voice::new();
        let accepted = voice.on_response("Battery is at 82 percent.");
        assert!(accepted > 0);
        assert_eq!(voice.playback_requests(), 1);
        assert_eq!(voice.playback_len(), accepted);

        let played = voice.playback_drain();
        assert_eq!(played.len(), accepted);
        assert!(played.iter().any(|sample| *sample != 0));
        assert_eq!(voice.playback_len(), 0);

        assert_eq!(voice.on_response(""), 0);
        assert!(!voice.engine.playback_pending());
    }
}