//! Local asynchronous stand-in for a network-backed intent model.
//!
//! `CloudProvider` owns the model boundary, not tool execution. A request owns
//! its prompt in one of four bounded records and rides the existing frame
//! clock's one-shot deadline list. The default one-second callback runs in the
//! frame TASK, converts the prompt into a fake local Intent, and hands it back
//! to the caller; no render path sleeps and no worker-thread-per-request exists.
//! A caller such as Weather can select a longer mock latency without changing
//! the Agent's default deadline.
//!
//! The endpoint field is deliberate HTTP architecture: once networking lands,
//! request submission can serialize the owned prompt to that endpoint and the
//! same completion record can receive the decoded Intent. Until then the mock
//! uses the deterministic local grammar so the visible Agent commands remain
//! useful. Regardless of provider, `agent::respond_to_intent` remains the only
//! route into deterministic tools.

use super::models::ModelRole;
use super::{Intent, IntentCallback, ModelProvider, ProviderError};
use crate::spinlock::IrqSpinLock;
use crate::ui::frame_clock;
use crate::ui::spring::Fix;
use alloc::string::String;
use core::sync::atomic::{AtomicU64, Ordering};

/// The product mock's intentional thinking latency. Reduced Motion never
/// shortens this wall deadline: it is work, not a visual transition.
pub const MOCK_DELAY_MS: u64 = 1_000;
const MAX_REQUESTS: usize = 4;

/// A replaceable model endpoint. `mock://local-intent` performs no I/O and
/// makes no network-availability claim.
pub struct CloudProvider {
    endpoint: &'static str,
    delay_ms: u64,
    /// Cloud completions always belong to the single main-brain role.
    role: ModelRole,
}

impl CloudProvider {
    pub const fn new(endpoint: &'static str) -> Self {
        Self::with_delay(endpoint, MOCK_DELAY_MS)
    }

    /// Select an explicit mock completion latency. This changes scheduling
    /// only; the endpoint still performs deterministic local work, not I/O.
    pub const fn with_delay(endpoint: &'static str, delay_ms: u64) -> Self {
        Self {
            endpoint,
            delay_ms,
            role: ModelRole::MainBrain,
        }
    }

    pub const fn local() -> Self {
        Self::new("mock://local-intent")
    }

    pub fn endpoint(&self) -> &'static str {
        self.endpoint
    }

    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    pub const fn role(&self) -> ModelRole {
        self.role
    }
}

struct PendingRequest {
    active: bool,
    /// Detects any accidental stale deadline after a record is reused.
    generation: u64,
    prompt: String,
    on_complete: IntentCallback,
    cookie: u64,
}

impl PendingRequest {
    const fn empty() -> Self {
        Self {
            active: false,
            generation: 0,
            prompt: String::new(),
            on_complete: discard_completion,
            cookie: 0,
        }
    }
}

fn discard_completion(_: Option<Intent>, _: u64) {}

static REQUESTS: IrqSpinLock<[PendingRequest; MAX_REQUESTS]> =
    IrqSpinLock::new([const { PendingRequest::empty() }; MAX_REQUESTS]);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

impl ModelProvider for CloudProvider {
    /// Synthesize the local fake Intent. This pure codec is called only when
    /// the asynchronous deadline lands, never before the requested delay.
    fn parse_intent(&self, prompt: &str) -> Option<Intent> {
        super::parse(prompt)
    }

    /// Accept an owned prompt and return immediately. The callback fires once
    /// after this provider's configured delay with the caller cookie unchanged.
    fn request_intent(
        &self,
        prompt: String,
        on_complete: IntentCallback,
        cookie: u64,
    ) -> Result<(), ProviderError> {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let index = {
            let mut requests = REQUESTS.lock();
            let Some(index) = requests.iter().position(|r| !r.active) else {
                return Err(ProviderError::NoRequestSlot);
            };
            requests[index] = PendingRequest {
                active: true,
                generation,
                prompt,
                on_complete,
                cookie,
            };
            index
        };

        // Eight low bits select the bounded record; the remaining bits reject
        // a stale callback if that record is ever cancelled and reused.
        let deadline_cookie = (generation << 8) | index as u64;
        if frame_clock::call_after(self.delay_ms, on_deadline, deadline_cookie).is_err() {
            let mut requests = REQUESTS.lock();
            if requests[index].active && requests[index].generation == generation {
                requests[index] = PendingRequest::empty();
            }
            return Err(ProviderError::NoDeadlineSlot);
        }
        Ok(())
    }
}

/// Frame-task deadline: take the owned record under the lock, then parse and
/// call arbitrary client code AFTER releasing it. No provider lock is nested
/// inside Agent UI, compositor, or tool locks.
fn on_deadline(_: Fix, deadline_cookie: u64) {
    let index = (deadline_cookie & 0xff) as usize;
    let generation = deadline_cookie >> 8;
    if index >= MAX_REQUESTS {
        return;
    }
    let (prompt, on_complete, cookie) = {
        let mut requests = REQUESTS.lock();
        if !requests[index].active || requests[index].generation != generation {
            return;
        }
        let request = core::mem::replace(&mut requests[index], PendingRequest::empty());
        (request.prompt, request.on_complete, request.cookie)
    };
    let provider = CloudProvider::local();
    let intent = provider.parse_intent(&prompt);
    on_complete(intent, cookie);
}

/// Bounded-registry introspection for tests and future transport diagnostics.
pub fn pending_requests() -> usize {
    REQUESTS.lock().iter().filter(|r| r.active).count()
}
