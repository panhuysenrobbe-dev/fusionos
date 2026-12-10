//! On-device provider: Gemma 4 E4B text intents and MiniCPM-o 4.5 vision.
//!
//! The repo's real trait is `crate::agent::ModelProvider` (`src/agent/mod.rs`).
//! It has exactly two methods and **no streaming API**:
//!
//! * `parse_intent(&self, prompt: &str) -> Option<Intent>`
//! * `request_intent(&self, prompt: String, on_complete: IntentCallback,
//!   cookie: u64) -> Result<(), ProviderError>`
//!
//! Streaming is therefore not a trait method here either. It is expressed on
//! the existing asynchronous completion channel: [`LocalProvider::analyze_image`]
//! returns immediately and delivers the answer as text chunks from the frame
//! clock's one-shot deadline list, one chunk per deadline, through a
//! [`VisionChunkCallback`]. No render path sleeps, no worker thread per
//! request exists, and no client callback runs while a provider lock is held.
//!
//! Both on-device models are mocks, exactly like `CloudProvider`: no weights
//! are loaded, no pixels are read, no inference happens. `parse_intent` reuses
//! the deterministic command codec, and [`vision_answer`] is a deterministic
//! stand-in for MiniCPM-o 4.5.

use super::models::{self, ModelDescriptor, ModelRole};
use super::{Intent, IntentCallback, ModelProvider, ProviderError};
use crate::spinlock::IrqSpinLock;
use crate::ui::frame_clock;
use crate::ui::spring::Fix;
use alloc::string::String;
use core::sync::atomic::{AtomicU64, Ordering};

/// On-device intent latency. Shorter than the cloud mock: the model is
/// resident, not a network hop.
pub const INTENT_DELAY_MS: u64 = 250;
/// Thinking latency before the first vision chunk.
pub const VISION_DELAY_MS: u64 = 400;
/// Frame-clock spacing between streamed vision chunks.
pub const VISION_CHUNK_MS: u64 = 60;
/// Upper bound on the bytes in one streamed chunk.
pub const CHUNK_BYTES: usize = 24;
/// Gemma is always resident; one on-demand Live session fits beside it.
const MAX_REQUESTS: usize = 2;

/// Streaming sink for a vision answer: one call per chunk, `done` on the last.
pub type VisionChunkCallback = fn(chunk: &str, done: bool, cookie: u64);

/// An on-device model. The role selects the registry entry, so the provider
/// can never claim a model it is not.
pub struct LocalProvider {
    role: ModelRole,
}

impl LocalProvider {
    /// Gemma 4 E4B: the always-resident on-device assistant.
    pub const fn assistant() -> Self {
        Self { role: ModelRole::LocalAssistant }
    }

    /// MiniCPM-o 4.5: the on-device multimodal (Live) model.
    pub const fn live() -> Self {
        Self { role: ModelRole::Live }
    }

    pub const fn role(&self) -> ModelRole {
        self.role
    }

    pub fn descriptor(&self) -> &'static ModelDescriptor {
        models::descriptor(self.role)
    }

    /// Image-analysis entry point. It accepts a capture path, returns
    /// immediately, and streams the model's answer to `on_chunk` from the
    /// frame task. There is no `analyze_image` anywhere else in the repo;
    /// this is it.
    pub fn analyze_image(
        &self,
        image_path: &str,
        on_chunk: VisionChunkCallback,
        cookie: u64,
    ) -> Result<(), ProviderError> {
        submit(
            Job::Vision { answer: vision_answer(image_path), offset: 0, on_chunk },
            cookie,
            VISION_DELAY_MS,
        )
    }
}

impl ModelProvider for LocalProvider {
    /// Same deterministic codec the cloud mock uses; the model boundary is
    /// the only thing that differs.
    fn parse_intent(&self, prompt: &str) -> Option<Intent> {
        super::parse(prompt)
    }

    /// Accept an owned prompt and return immediately; the callback fires once
    /// after [`INTENT_DELAY_MS`] with the caller cookie unchanged.
    fn request_intent(
        &self,
        prompt: String,
        on_complete: IntentCallback,
        cookie: u64,
    ) -> Result<(), ProviderError> {
        submit(Job::Intent { prompt, on_complete }, cookie, INTENT_DELAY_MS)
    }
}

enum Job {
    Idle,
    Intent { prompt: String, on_complete: IntentCallback },
    Vision { answer: String, offset: usize, on_chunk: VisionChunkCallback },
}

struct Pending {
    active: bool,
    /// Detects any accidental stale deadline after a record is reused.
    generation: u64,
    job: Job,
    cookie: u64,
}

impl Pending {
    const fn empty() -> Self {
        Self { active: false, generation: 0, job: Job::Idle, cookie: 0 }
    }
}

static REQUESTS: IrqSpinLock<[Pending; MAX_REQUESTS]> =
    IrqSpinLock::new([const { Pending::empty() }; MAX_REQUESTS]);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Bounded-registry introspection for tests and future diagnostics.
pub fn pending_requests() -> usize {
    REQUESTS.lock().iter().filter(|r| r.active).count()
}

fn submit(job: Job, cookie: u64, delay_ms: u64) -> Result<(), ProviderError> {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let index = {
        let mut requests = REQUESTS.lock();
        let Some(index) = requests.iter().position(|r| !r.active) else {
            return Err(ProviderError::NoRequestSlot);
        };
        requests[index] = Pending { active: true, generation, job, cookie };
        index
    };

    // Eight low bits select the bounded record; the remaining bits reject a
    // stale callback if that record is ever cancelled and reused.
    let deadline_cookie = (generation << 8) | index as u64;
    if frame_clock::call_after(delay_ms, on_deadline, deadline_cookie).is_err() {
        let mut requests = REQUESTS.lock();
        if requests[index].active && requests[index].generation == generation {
            requests[index] = Pending::empty();
        }
        return Err(ProviderError::NoDeadlineSlot);
    }
    Ok(())
}

/// Frame-task deadline: take the job under the lock, then run client code
/// AFTER releasing it. A vision job keeps its record and re-arms itself for
/// the next chunk; an intent job retires its record.
fn on_deadline(_: Fix, deadline_cookie: u64) {
    let index = (deadline_cookie & 0xff) as usize;
    let generation = deadline_cookie >> 8;
    if index >= MAX_REQUESTS {
        return;
    }
    let (job, cookie) = {
        let mut requests = REQUESTS.lock();
        let pending = &mut requests[index];
        if !pending.active || pending.generation != generation {
            return;
        }
        let job = core::mem::replace(&mut pending.job, Job::Idle);
        let cookie = pending.cookie;
        if !matches!(job, Job::Vision { .. }) {
            requests[index] = Pending::empty();
        }
        (job, cookie)
    };

    match job {
        Job::Idle => {}
        Job::Intent { prompt, on_complete } => {
            let intent = LocalProvider::assistant().parse_intent(&prompt);
            on_complete(intent, cookie);
        }
        Job::Vision { answer, offset, on_chunk } => {
            let end = next_chunk_end(&answer, offset);
            let done = end == answer.len();
            on_chunk(&answer[offset..end], done, cookie);
            if !done {
                let mut requests = REQUESTS.lock();
                if requests[index].active && requests[index].generation == generation {
                    requests[index].job = Job::Vision { answer, offset: end, on_chunk };
                    let next = (generation << 8) | index as u64;
                    if frame_clock::call_after(VISION_CHUNK_MS, on_deadline, next).is_err() {
                        requests[index] = Pending::empty();
                    }
                }
            }
        }
    }
}

/// End of the chunk starting at `offset`: at most [`CHUNK_BYTES`] bytes, always
/// on a UTF-8 boundary. `offset` is a boundary, so the loop terminates.
fn next_chunk_end(text: &str, offset: usize) -> usize {
    let mut end = offset + CHUNK_BYTES;
    if end >= text.len() {
        return text.len();
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Deterministic stand-in for MiniCPM-o 4.5. It reads no pixels and runs no
/// inference: the answer is derived from the capture path and the frame
/// geometry alone, so tests and the mock UI stay reproducible.
pub fn vision_answer(image_path: &str) -> String {
    let model = models::descriptor(ModelRole::Live);
    let mut text = String::from(model.name);
    text.push_str(" (mock, no inference) analysed ");
    text.push_str(image_path);
    text.push_str(": 1080x2340 ARGB8888 frame, 10108800 bytes, gradient #0A0A0F to #FF6B5A with dimmed diagonal stripes.");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_map_to_registry_entries() {
        assert_eq!(LocalProvider::assistant().descriptor().id, "gemma-4-e4b");
        assert_eq!(LocalProvider::live().descriptor().id, "minicpm-o-4.5");
        assert_eq!(LocalProvider::live().role(), ModelRole::Live);
        assert_eq!(LocalProvider::assistant().role(), ModelRole::LocalAssistant);
    }

    #[test]
    fn vision_answer_names_the_model_and_the_capture_path() {
        let answer = vision_answer("/tmp/camera_capture.raw");
        assert!(answer.contains(models::descriptor(ModelRole::Live).name));
        assert!(answer.contains("/tmp/camera_capture.raw"));
    }

    #[test]
    fn chunks_cover_the_answer_once_on_char_boundaries() {
        let answer = vision_answer("/tmp/camera_capture.raw");
        let mut offset = 0;
        let mut chunks = 0;
        while offset < answer.len() {
            let end = next_chunk_end(&answer, offset);
            assert!(end > offset);
            assert!(end - offset <= CHUNK_BYTES);
            assert!(answer.is_char_boundary(end));
            offset = end;
            chunks += 1;
        }
        assert!(chunks > 1);
    }

    #[test]
    fn empty_answer_is_one_empty_done_chunk() {
        assert_eq!(next_chunk_end("", 0), 0);
    }

    #[test]
    fn intent_path_uses_the_deterministic_codec() {
        // Same codec as the cloud mock: the model boundary is the only
        // difference between the two providers.
        let provider = LocalProvider::assistant();
        assert_eq!(provider.parse_intent(""), super::super::parse(""));
    }
}