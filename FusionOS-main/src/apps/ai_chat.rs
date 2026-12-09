//! Native AI Chat: a thin ring-3 view over a shared, kernel-side chat model.
//!
//! The ModelProvider remains the existing deterministic one-second intent mock;
//! this module does not claim generative inference or network access. Provider
//! replies are revealed in bounded chunks to exercise the real streaming UI.
//! Trusted rendering owns message layout, Orb motion, and the five-layer Glass
//! input material. The userspace blob only forwards UiEvents and presents.

use crate::agent::cloud_provider::CloudProvider;
use crate::agent::memory::{self, MemoryResult, Query};
use crate::agent::{self, Intent, ModelProvider};
use crate::spinlock::IrqSpinLock;
use crate::ui::app::UiEvent;
use crate::ui::compositor::Rect;
use crate::ui::font_ui::{self, Weight};
use crate::ui::glass::{self, GlassFrame};
use crate::ui::motion;
use crate::ui::settings;
use crate::ui::spring::{self, Fix, SpringState, FIX_ONE};
use crate::ui::surface::SurfaceMut;
use crate::ui::text;
use crate::ui::theme::{self, Token};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub const MAX_MESSAGES: usize = 64;
pub const MAX_PROMPT_CHARS: usize = 256;
pub const MAX_MESSAGE_BYTES: usize = 4_096;
pub const STREAM_CHUNK_CHARS: usize = 4;
pub const STREAM_INTERVAL_MS: u64 = 40;
pub const ORB_FRAME_INTERVAL_MS: u64 = 80;
pub const LISTENING_FRAME_INTERVAL_MS: u64 = 40;
pub const MOCK_LISTENING_MS: u64 = 800;
pub const MOCK_TRANSCRIPTION: &str = "Show me the battery status";
pub const PREPAID_INITIAL_CENTS: u32 = 500;
pub const TOP_UP_CENTS: u32 = 500;
pub const ESTIMATED_SEND_COST_CENTS: u32 = 3;
pub const ESTIMATED_SEND_COST: &str = "≈ €0.03";

const MARGIN: i32 = 12;
const HEADER_HEIGHT: i32 = 56;
const INPUT_HEIGHT: i32 = 48;
const BUBBLE_RADIUS: i32 = 12;
const BUBBLE_PAD_X: i32 = 10;
const BUBBLE_PAD_Y: i32 = 8;
const MESSAGE_GAP: usize = 8;

/// R4's app-local picker. These display profiles deliberately do not overwrite
/// agent::models' MainBrain/LocalAssistant/Live runtime role registry. In this
/// mock phase every choice uses the same deterministic ModelProvider.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelChoice {
    DeepSeek,
    Glm,
    Kimi,
}

impl ModelChoice {
    pub const ALL: [ModelChoice; 3] = [Self::DeepSeek, Self::Glm, Self::Kimi];

    pub const fn name(self) -> &'static str {
        match self {
            Self::DeepSeek => "DeepSeek V4.1 Flash",
            Self::Glm => "GLM-5.3-Flash",
            Self::Kimi => "Kimi K3.1 Pro",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct ChatSnapshot {
    pub messages: Vec<ChatMessage>,
    pub prompt: String,
    pub thinking: bool,
    pub streaming: bool,
    pub scroll: usize,
    pub max_scroll: usize,
    pub orb_scale: Fix,
    pub selected_model: ModelChoice,
    pub model_menu_open: bool,
    pub balance_cents: u32,
    pub listening: bool,
    pub listening_spring: Fix,
}

#[derive(Clone, Debug)]
struct Stream {
    full: String,
    visible_bytes: usize,
}

struct Shared {
    width: i32,
    height: i32,
    messages: Vec<ChatMessage>,
    prompt: String,
    prompt_focused: bool,
    thinking: bool,
    thinking_started_ms: u64,
    stream: Option<Stream>,
    generation: u64,
    scroll: usize,
    follow_tail: bool,
    selected_model: ModelChoice,
    model_menu_open: bool,
    balance_cents: u32,
    pending_memory: Vec<String>,
    listening: bool,
    listening_started_ms: u64,
    listening_last_ms: u64,
    listening_motion: SpringState,
    voice_generation: u64,
}

impl Shared {
    const fn fresh(generation: u64) -> Self {
        Self {
            width: 320,
            height: 240,
            messages: Vec::new(),
            prompt: String::new(),
            prompt_focused: true,
            thinking: false,
            thinking_started_ms: 0,
            stream: None,
            generation,
            scroll: 0,
            follow_tail: true,
            selected_model: ModelChoice::DeepSeek,
            model_menu_open: false,
            balance_cents: PREPAID_INITIAL_CENTS,
            pending_memory: Vec::new(),
            listening: false,
            listening_started_ms: 0,
            listening_last_ms: 0,
            listening_motion: SpringState::new(0, FIX_ONE, 0),
            voice_generation: 0,
        }
    }

    fn busy(&self) -> bool {
        self.thinking || self.stream.is_some()
    }

    fn push(&mut self, role: MessageRole, text: &str) {
        if self.messages.len() >= MAX_MESSAGES {
            self.messages.remove(0);
        }
        self.messages.push(ChatMessage {
            role,
            text: bounded_text(text),
        });
    }
}

static SHARED: IrqSpinLock<Shared> = IrqSpinLock::new(Shared::fresh(0));
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static NEXT_VOICE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn bounded_text(text: &str) -> String {
    let mut end = text.len().min(MAX_MESSAGE_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    String::from(&text[..end])
}

fn notify_repaint() {
    crate::ui::app::broadcast_event(UiEvent::Repaint);
}

pub fn reset() {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    *SHARED.lock() = Shared::fresh(generation);
}

/// Geometry is shared by hit-testing, rendering, and QEMU assertions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChatLayout {
    pub header: Rect,
    pub transcript: Rect,
    pub input: Rect,
    pub microphone: Rect,
    pub send: Rect,
    pub estimate: Rect,
    pub orb: Rect,
    pub model_button: Rect,
    pub model_menu: Rect,
    pub model_rows: [Rect; 3],
    pub credits: Rect,
    pub top_up: Rect,
}

pub fn layout(width: i32, height: i32) -> ChatLayout {
    let safe_width = width.max(0);
    let safe_height = height.max(0);
    let input_y = (safe_height - MARGIN - INPUT_HEIGHT).max(HEADER_HEIGHT);
    let input_w = (safe_width - 2 * MARGIN).max(0) as u32;
    let send_w = 56_i32.min(input_w as i32 / 3).max(0);
    let send = Rect::new(
        MARGIN + input_w as i32 - send_w - 8,
        input_y + 8,
        send_w as u32,
        32,
    );
    let estimate = Rect::new(send.x - 72, input_y + 8, 64, 32);
    let microphone = Rect::new(MARGIN + 8, input_y + 8, 32, 32);
    let orb_x = (safe_width - 44).max(0);
    let model_button = Rect::new(122, 6, (orb_x - 130).max(0) as u32, 28);
    let model_menu = Rect::new(MARGIN, 52, input_w, 120);
    let model_rows = core::array::from_fn(|index| {
        Rect::new(MARGIN + 8, 58 + index as i32 * 28, input_w.saturating_sub(16), 28)
    });
    let credits = Rect::new(MARGIN + 8, 142, input_w.saturating_sub(16), 28);
    let top_up = Rect::new(
        MARGIN + input_w as i32 - 76,
        145,
        68.min(input_w as i32 / 3).max(0) as u32,
        22,
    );
    ChatLayout {
        header: Rect::new(0, 0, safe_width as u32, HEADER_HEIGHT as u32),
        transcript: Rect::new(
            MARGIN,
            HEADER_HEIGHT,
            input_w,
            (input_y - MARGIN - HEADER_HEIGHT).max(0) as u32,
        ),
        input: Rect::new(MARGIN, input_y, input_w, INPUT_HEIGHT as u32),
        microphone,
        send,
        estimate,
        orb: Rect::new(orb_x, 12, 32, 32),
        model_button,
        model_menu,
        model_rows,
        credits,
        top_up,
    }
}

/// One visible bubble and its already wrapped lines. `rect` is in app-surface
/// coordinates; partially visible rows are clipped to the transcript by render.
#[derive(Clone, Debug)]
pub struct MessageLayout {
    pub message_index: usize,
    pub role: MessageRole,
    pub rect: Rect,
    pub lines: Vec<String>,
}

fn wrap_text(value: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(1);
    let mut lines = Vec::new();
    for source_line in value.split('\n') {
        let mut line = String::new();
        let mut count = 0;
        for character in source_line.chars() {
            if count == columns {
                lines.push(line);
                line = String::new();
                count = 0;
            }
            line.push(character);
            count += 1;
        }
        lines.push(line);
    }
    lines
}

fn bubble_columns(width: i32) -> usize {
    let max_bubble = (width.max(0) * 3 / 4).max(font_ui::BODY.advance() as i32);
    ((max_bubble - 2 * BUBBLE_PAD_X).max(1) / font_ui::BODY.advance() as i32) as usize
}

fn measured_message(message: &ChatMessage, columns: usize) -> (Vec<String>, i32, usize) {
    let lines = wrap_text(&message.text, columns);
    let widest = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0);
    let height = BUBBLE_PAD_Y * 2 + lines.len() as i32 * font_ui::BODY.line_height() as i32;
    (lines, height, widest)
}

fn content_height(messages: &[ChatMessage], width: i32) -> usize {
    let columns = bubble_columns(width);
    messages
        .iter()
        .map(|message| measured_message(message, columns).1 as usize + MESSAGE_GAP)
        .sum()
}

pub fn max_scroll(messages: &[ChatMessage], width: i32, height: i32) -> usize {
    let lay = layout(width, height);
    content_height(messages, lay.transcript.w as i32)
        .saturating_sub(lay.transcript.h as usize)
}

pub fn visible_messages(
    messages: &[ChatMessage],
    width: i32,
    height: i32,
    scroll: usize,
) -> Vec<MessageLayout> {
    let lay = layout(width, height);
    let columns = bubble_columns(lay.transcript.w as i32);
    let max_bubble = (lay.transcript.w as i32 * 3 / 4).max(1);
    let mut output = Vec::new();
    let mut content_y = 0_usize;
    for (message_index, message) in messages.iter().enumerate() {
        let (lines, bubble_h, widest) = measured_message(message, columns);
        let text_width = (widest as i32 * font_ui::BODY.advance() as i32 + 2 * BUBBLE_PAD_X)
            .min(max_bubble);
        let bubble_w = text_width.max(font_ui::BODY.advance() as i32 + 2 * BUBBLE_PAD_X);
        let right = lay.transcript.x + lay.transcript.w as i32;
        let x = match message.role {
            MessageRole::User => right - bubble_w,
            MessageRole::Assistant => lay.transcript.x,
        };
        let y = lay.transcript.y + content_y as i32 - scroll as i32;
        let rect = Rect::new(x, y, bubble_w as u32, bubble_h as u32);
        let bottom = y + bubble_h;
        let transcript_bottom = lay.transcript.y + lay.transcript.h as i32;
        if bottom > lay.transcript.y && y < transcript_bottom {
            output.push(MessageLayout {
                message_index,
                role: message.role,
                rect,
                lines,
            });
        }
        content_y = content_y.saturating_add(bubble_h as usize + MESSAGE_GAP);
    }
    output
}

fn orb_scale(shared: &Shared) -> Fix {
    if !shared.thinking || settings::reduced_motion() {
        return FIX_ONE;
    }
    motion::orb_scale(
        crate::timer::uptime_ms().saturating_sub(shared.thinking_started_ms),
    )
}

fn snapshot_of(shared: &Shared) -> ChatSnapshot {
    let max_scroll = max_scroll(&shared.messages, shared.width, shared.height);
    ChatSnapshot {
        messages: shared.messages.clone(),
        prompt: shared.prompt.clone(),
        thinking: shared.thinking,
        streaming: shared.stream.is_some(),
        scroll: shared.scroll.min(max_scroll),
        max_scroll,
        orb_scale: orb_scale(shared),
        selected_model: shared.selected_model,
        model_menu_open: shared.model_menu_open,
        balance_cents: shared.balance_cents,
        listening: shared.listening,
        listening_spring: shared.listening_motion.position(),
    }
}

pub fn snapshot() -> ChatSnapshot {
    snapshot_of(&SHARED.lock())
}

pub fn balance_label() -> String {
    let cents = SHARED.lock().balance_cents;
    alloc::format!("€{}.{:02}", cents / 100, cents % 100)
}

pub fn select_model(choice: ModelChoice) {
    let mut shared = SHARED.lock();
    shared.selected_model = choice;
    shared.model_menu_open = false;
}

/// Add mock prepaid credit only. There is no payment sheet, currency account,
/// network transaction, or real purchase behind this control.
pub fn top_up() {
    let mut shared = SHARED.lock();
    shared.balance_cents = shared.balance_cents.saturating_add(TOP_UP_CENTS).min(10_000);
}

// ---------------------------------------------------------------------------
// Asynchronous mock provider and bounded streaming
// ---------------------------------------------------------------------------

fn context_line(result: MemoryResult) -> String {
    let line = match result {
        MemoryResult::Fact(fact) => alloc::format!("{} = {}", fact.key, fact.value),
        MemoryResult::Content(item) => item.text,
        MemoryResult::Intent(item) => item.text,
        MemoryResult::Working(task) => {
            alloc::format!("{}/{} = {}", task.device_id, task.task_id, task.state)
        }
        MemoryResult::Procedural(memory::procedural::ProceduralMatch::Rule(rule)) => {
            alloc::format!("{} -> {}", rule.condition, rule.action)
        }
        MemoryResult::Procedural(memory::procedural::ProceduralMatch::Preference(preference)) => {
            alloc::format!("{}/{} track {:?}", preference.intent, preference.app, preference.track)
        }
        MemoryResult::Conversation(entry) => entry.text,
    };
    bounded_text(&line)
        .chars()
        .take(64)
        .collect::<String>()
}

/// Read only through the canonical fixed-order context router. These local
/// snippets augment the deterministic mock reply; they are never sent to the
/// ModelProvider or presented as model-generated memory recall.
fn memory_context(text: &str) -> Vec<String> {
    memory::query(Query::new(text, "", "ai_chat"))
        .matches
        .into_iter()
        .take(2)
        .map(|matched| context_line(matched.result))
        .collect()
}

/// Accept one prompt without blocking the app. Single-flight ordering keeps a
/// late provider completion from overtaking a newer exchange. Editing remains
/// available while busy, but Enter cannot erase the next draft prematurely.
pub fn submit(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_PROMPT_CHARS {
        return false;
    }
    let pending_memory = memory_context(text);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    {
        let mut shared = SHARED.lock();
        if shared.busy() || shared.balance_cents < ESTIMATED_SEND_COST_CENTS {
            return false;
        }
        shared.generation = generation;
        shared.balance_cents -= ESTIMATED_SEND_COST_CENTS;
        shared.model_menu_open = false;
        shared.pending_memory = pending_memory;
        shared.listening = false;
        shared.push(MessageRole::User, text);
        shared.prompt.clear();
        shared.thinking = true;
        shared.thinking_started_ms = crate::timer::uptime_ms();
        shared.stream = None;
        shared.follow_tail = true;
    }
    notify_repaint();

    let provider = CloudProvider::local();
    if provider
        .request_intent(String::from(text), on_model_complete, generation)
        .is_err()
    {
        on_registration_failed(generation);
        return false;
    }
    arm_thinking_frame(generation);
    true
}

fn on_model_complete(intent: Option<Intent>, generation: u64) {
    {
        let shared = SHARED.lock();
        if shared.generation != generation || !shared.thinking {
            return;
        }
    }

    // Tool execution and response construction run with no chat lock held.
    // A reset or app-model replacement can therefore never deadlock here.
    let mut response = agent::respond_to_intent(intent);
    {
        let mut shared = SHARED.lock();
        if shared.generation != generation || !shared.thinking {
            return;
        }
        let memory = core::mem::take(&mut shared.pending_memory);
        if !memory.is_empty() {
            response.message.push_str(" Canonical memory: ");
            response.message.push_str(&memory.join(" | "));
            response.message.push('.');
        }
        shared.thinking = false;
        shared.thinking_started_ms = 0;
        shared.push(MessageRole::Assistant, "");
        shared.stream = Some(Stream {
            full: response.message,
            visible_bytes: 0,
        });
    }
    notify_repaint();
    arm_stream_frame(generation);
}

fn on_registration_failed(generation: u64) {
    {
        let mut shared = SHARED.lock();
        if shared.generation != generation || !shared.thinking {
            return;
        }
        shared.thinking = false;
        shared.thinking_started_ms = 0;
        shared.pending_memory.clear();
        shared.balance_cents = shared.balance_cents.saturating_add(ESTIMATED_SEND_COST_CENTS);
        shared.push(
            MessageRole::Assistant,
            "The local mock model is busy. Please try again.",
        );
    }
    notify_repaint();
}

fn arm_thinking_frame(generation: u64) {
    if settings::reduced_motion() {
        return;
    }
    // Failure leaves a static busy Orb; the independently registered provider
    // completion still arrives and streaming remains fully functional.
    let _ = crate::ui::frame_clock::call_after(
        ORB_FRAME_INTERVAL_MS,
        thinking_frame,
        generation,
    );
}

fn thinking_frame(_: Fix, generation: u64) {
    {
        let shared = SHARED.lock();
        if shared.generation != generation || !shared.thinking {
            return;
        }
    }
    notify_repaint();
    arm_thinking_frame(generation);
}

fn arm_stream_frame(generation: u64) {
    if crate::ui::frame_clock::call_after(STREAM_INTERVAL_MS, stream_frame, generation).is_err() {
        // Clock exhaustion must not strand a permanently partial reply.
        finish_stream_now(generation);
    }
}

fn stream_frame(_: Fix, generation: u64) {
    let more = {
        let mut shared = SHARED.lock();
        if shared.generation != generation {
            return;
        }
        let (visible, more) = {
            let Some(stream) = shared.stream.as_mut() else {
                return;
            };
            let target = (stream.visible_bytes + STREAM_CHUNK_CHARS).min(stream.full.len());
            stream.visible_bytes = target;
            while !stream.full.is_char_boundary(stream.visible_bytes) {
                stream.visible_bytes += 1;
            }
            (
                stream.full[..stream.visible_bytes].to_string(),
                stream.visible_bytes < stream.full.len(),
            )
        };
        if let Some(message) = shared.messages.last_mut() {
            message.text = visible;
        }
        more
    };
    if !more {
        let mut shared = SHARED.lock();
        if shared.generation == generation {
            shared.stream = None;
        }
    }
    notify_repaint();
    if more {
        arm_stream_frame(generation);
    }
}

fn finish_stream_now(generation: u64) {
    {
        let mut shared = SHARED.lock();
        if shared.generation != generation {
            return;
        }
        let Some(stream) = shared.stream.take() else {
            return;
        };
        if let Some(message) = shared.messages.last_mut() {
            message.text = stream.full;
        }
    }
    notify_repaint();
}

/// Add deterministic transcript fixtures without invoking a provider. This is
/// also the bounded restore seam for a future persisted native-chat session.
pub fn test_push_message(role: MessageRole, text: &str) {
    let mut shared = SHARED.lock();
    shared.push(role, text);
    shared.follow_tail = true;
}

pub fn scroll_by(delta: i32, width: i32, height: i32) {
    let mut shared = SHARED.lock();
    shared.width = width;
    shared.height = height;
    let maximum = max_scroll(&shared.messages, width, height);
    shared.scroll = if delta < 0 {
        shared.scroll.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        shared.scroll.saturating_add(delta as usize).min(maximum)
    };
    shared.follow_tail = shared.scroll == maximum;
}

// ---------------------------------------------------------------------------
// R4 microphone mock: spring Listening state and deterministic transcription
// ---------------------------------------------------------------------------

/// Start or cancel the explicitly mocked microphone session. QEMU supplies no
/// microphone or camera here; no audio, speech model, or vision capture occurs.
pub fn toggle_listening() -> bool {
    let (listening, voice_generation) = {
        let mut shared = SHARED.lock();
        if shared.listening {
            shared.listening = false;
            (false, shared.voice_generation)
        } else {
            let generation = NEXT_VOICE_GENERATION.fetch_add(1, Ordering::Relaxed);
            let now = crate::timer::uptime_ms();
            shared.voice_generation = generation;
            shared.listening = true;
            shared.listening_started_ms = now;
            shared.listening_last_ms = now;
            shared.listening_motion = if settings::reduced_motion() {
                SpringState::new(FIX_ONE, FIX_ONE, 0)
            } else {
                SpringState::new(0, FIX_ONE, 0)
            };
            shared.model_menu_open = false;
            (true, generation)
        }
    };
    notify_repaint();
    if listening {
        arm_listening_frame(voice_generation);
    }
    listening
}

fn append_mock_transcription(shared: &mut Shared) {
    if !shared.prompt.is_empty() && shared.prompt.chars().count() < MAX_PROMPT_CHARS {
        shared.prompt.push(' ');
    }
    for character in MOCK_TRANSCRIPTION.chars() {
        if shared.prompt.chars().count() >= MAX_PROMPT_CHARS {
            break;
        }
        shared.prompt.push(character);
    }
    shared.prompt_focused = true;
}

fn finish_listening(voice_generation: u64) {
    {
        let mut shared = SHARED.lock();
        if !shared.listening || shared.voice_generation != voice_generation {
            return;
        }
        shared.listening = false;
        append_mock_transcription(&mut shared);
    }
    notify_repaint();
}

fn arm_listening_frame(voice_generation: u64) {
    if crate::ui::frame_clock::call_after(
        LISTENING_FRAME_INTERVAL_MS,
        listening_frame,
        voice_generation,
    )
    .is_err()
    {
        // Clock exhaustion may skip animation, never strand the Listening state.
        finish_listening(voice_generation);
    }
}

fn listening_frame(_: Fix, voice_generation: u64) {
    let complete = {
        let mut shared = SHARED.lock();
        if !shared.listening || shared.voice_generation != voice_generation {
            return;
        }
        let now = crate::timer::uptime_ms();
        let elapsed = now.saturating_sub(shared.listening_last_ms);
        shared.listening_last_ms = now;
        if settings::reduced_motion() {
            shared.listening_motion = SpringState::new(FIX_ONE, FIX_ONE, 0);
        } else {
            let delta = elapsed.min((i64::MAX / FIX_ONE) as u64) as Fix;
            shared
                .listening_motion
                .advance(spring::SPRING_REST_UI, delta * FIX_ONE / 1000);
        }
        now.saturating_sub(shared.listening_started_ms) >= MOCK_LISTENING_MS
    };
    if complete {
        finish_listening(voice_generation);
    } else {
        notify_repaint();
        arm_listening_frame(voice_generation);
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

enum After {
    Nothing,
    Redraw,
    Submit(String),
}

pub fn handle_event(event: UiEvent, width: i32, height: i32) -> bool {
    {
        let mut shared = SHARED.lock();
        shared.width = width;
        shared.height = height;
    }
    match event {
        UiEvent::Key(key) => handle_key(key),
        UiEvent::KeyMod {
            key,
            ctrl: false,
            alt: false,
            ..
        } => handle_key(key),
        UiEvent::Tap { x, y } => {
            let lay = layout(width, height);
            if SHARED.lock().model_menu_open {
                if let Some(index) = lay.model_rows.iter().position(|row| row.contains(x, y)) {
                    select_model(ModelChoice::ALL[index]);
                } else if lay.top_up.contains(x, y) {
                    top_up();
                } else {
                    SHARED.lock().model_menu_open = false;
                }
                return true;
            }
            if lay.model_button.contains(x, y) {
                let mut shared = SHARED.lock();
                shared.model_menu_open = !shared.model_menu_open;
                return true;
            }
            if lay.microphone.contains(x, y) {
                toggle_listening();
                true
            } else if lay.send.contains(x, y) {
                let draft = {
                    let mut shared = SHARED.lock();
                    if shared.busy()
                        || shared.balance_cents < ESTIMATED_SEND_COST_CENTS
                        || shared.prompt.trim().is_empty()
                    {
                        return true;
                    }
                    core::mem::take(&mut shared.prompt)
                };
                submit(&draft)
            } else if lay.input.contains(x, y) {
                SHARED.lock().prompt_focused = true;
                true
            } else {
                false
            }
        }
        UiEvent::Swipe { x, y, dy, .. } => {
            let lay = layout(width, height);
            if !lay.transcript.contains(x, y) {
                return false;
            }
            scroll_by(-dy * 2, width, height);
            true
        }
        UiEvent::Repaint => true,
        UiEvent::LongPress { .. } | UiEvent::KeyMod { .. } => false,
    }
}

fn handle_key(key: char) -> bool {
    let after = {
        let mut shared = SHARED.lock();
        if !shared.prompt_focused {
            return false;
        }
        // A real edit cancels mock listening so delayed transcription cannot
        // overwrite or append to text the user started entering instead.
        shared.listening = false;
        match key {
            '\n' | '\r'
                if shared.busy() || shared.balance_cents < ESTIMATED_SEND_COST_CENTS =>
            {
                After::Nothing
            }
            '\n' | '\r' => {
                let draft = core::mem::take(&mut shared.prompt);
                if draft.trim().is_empty() {
                    After::Nothing
                } else {
                    After::Submit(draft)
                }
            }
            '\x1b' => {
                shared.prompt.clear();
                After::Redraw
            }
            '\x08' | '\x7f' => {
                shared.prompt.pop();
                After::Redraw
            }
            key if !key.is_control() && shared.prompt.chars().count() < MAX_PROMPT_CHARS => {
                shared.prompt.push(key);
                After::Redraw
            }
            _ => After::Nothing,
        }
    };
    match after {
        After::Submit(draft) => submit(&draft),
        After::Redraw => {
            notify_repaint();
            true
        }
        After::Nothing => true,
    }
}

// ---------------------------------------------------------------------------
// Trusted direct SurfaceMut rendering
// ---------------------------------------------------------------------------

pub struct ChatFrame {
    pub snapshot: ChatSnapshot,
    pub input_glass: GlassFrame,
}

fn rounded_inset(row: i32, height: i32, radius: i32) -> i32 {
    let distance = if row < radius {
        radius - row
    } else if row >= height - radius {
        row - (height - radius - 1)
    } else {
        0
    };
    if distance <= 0 {
        return 0;
    }
    let radius = radius.min(height / 2);
    let distance = distance.min(radius);
    radius - isqrt((radius * radius - distance * distance) as u64) as i32
}

fn fill_bubble(target: &mut SurfaceMut, rect: Rect, clip: Rect, color: u32) {
    for row in 0..rect.h as i32 {
        let y = rect.y + row;
        if y < clip.y || y >= clip.y + clip.h as i32 {
            continue;
        }
        let inset = rounded_inset(row, rect.h as i32, BUBBLE_RADIUS);
        let width = (rect.w as i32 - 2 * inset).max(0) as u32;
        target.fill_rect(rect.x + inset, y, width, 1, color);
    }
}

fn fill_circle(target: &mut SurfaceMut, bounds: Rect, color: u32) {
    let radius = (bounds.w.min(bounds.h) / 2) as i32;
    let center_x = bounds.x + bounds.w as i32 / 2;
    let center_y = bounds.y + bounds.h as i32 / 2;
    for y in bounds.y..bounds.y + bounds.h as i32 {
        for x in bounds.x..bounds.x + bounds.w as i32 {
            let dx = x - center_x;
            let dy = y - center_y;
            if dx * dx + dy * dy <= radius * radius {
                target.put_pixel(x, y, color);
            }
        }
    }
}

fn isqrt(value: u64) -> u64 {
    if value == 0 {
        return 0;
    }
    let mut x = value;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}

/// The bitmap font intentionally covers printable ASCII only. R4's currency
/// and estimate labels use these tiny semantic-color rasters rather than
/// rendering '?' or pretending that EUR is the requested euro sign.
fn draw_bitmap(target: &mut SurfaceMut, x: i32, y: i32, color: u32, rows: &[&str]) {
    for (row, bits) in rows.iter().enumerate() {
        for (column, bit) in bits.bytes().enumerate() {
            if bit == b'1' {
                target.put_pixel(x + column as i32, y + row as i32, color);
            }
        }
    }
}

fn draw_euro(target: &mut SurfaceMut, x: i32, y: i32, color: u32) {
    draw_bitmap(
        target,
        x,
        y,
        color,
        &[
            "0001100", "0010010", "0100000", "1111100", "0100000", "1111100",
            "0100000", "0010010", "0001100",
        ],
    );
}

fn draw_approx(target: &mut SurfaceMut, x: i32, y: i32, color: u32) {
    draw_bitmap(
        target,
        x,
        y,
        color,
        &[
            "0000000", "0110001", "1001010", "0010100", "0000000", "0110001",
            "1001010", "0010100",
        ],
    );
}

fn draw_microphone(target: &mut SurfaceMut, bounds: Rect, color: u32) {
    let rows = [
        "000111000",
        "001000100",
        "001000100",
        "001000100",
        "001000100",
        "001000100",
        "000111000",
        "000010000",
        "000010000",
        "001111100",
    ];
    let x = bounds.x + (bounds.w as i32 - 9) / 2;
    let y = bounds.y + (bounds.h as i32 - rows.len() as i32) / 2;
    draw_bitmap(target, x, y, color, &rows);
}

fn prompt_tail(prompt: &str, columns: usize) -> &str {
    let count = prompt.chars().count();
    if count <= columns {
        return prompt;
    }
    prompt
        .char_indices()
        .nth(count - columns)
        .map(|(index, _)| &prompt[index..])
        .unwrap_or(prompt)
}

/// Draw one complete native frame and retain the exact Glass command list for
/// inspection. Unlike the old canvas record ABI, this path executes the actual
/// blur/base/ambient/edge recipe on the app-owned surface.
pub fn render(target: &mut SurfaceMut) -> ChatFrame {
    let (width, height) = (target.width as i32, target.height as i32);
    let lay = layout(width, height);
    let mut shared = SHARED.lock();
    shared.width = width;
    shared.height = height;
    let maximum = max_scroll(&shared.messages, width, height);
    if shared.follow_tail {
        shared.scroll = maximum;
    } else {
        shared.scroll = shared.scroll.min(maximum);
    }

    target.fill_rect(0, 0, target.width, target.height, settings::token_color(Token::Bg));
    text::draw_text(
        target,
        MARGIN,
        10,
        font_ui::DISPLAY,
        Weight::Medium,
        settings::token_color(Token::TextPrimary),
        "AI Chat",
    );
    text::draw_text(
        target,
        MARGIN,
        38,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextSecondary),
        if shared.listening {
            "Mock mic | no audio capture"
        } else if shared.busy() {
            "Mock model | thinking + streaming"
        } else {
            "Mock model | intent runtime"
        },
    );

    target.fill_rect(
        lay.model_button.x,
        lay.model_button.y,
        lay.model_button.w,
        lay.model_button.h,
        settings::token_color(Token::SurfaceRaised),
    );
    text::draw_text(
        target,
        lay.model_button.x + 8,
        lay.model_button.y + 9,
        font_ui::TAB_LABEL,
        Weight::Regular,
        settings::token_color(Token::TextPrimary),
        shared.selected_model.name(),
    );

    let scale = orb_scale(&shared);
    let orb_w = ((lay.orb.w as i64 * scale as i64) >> 16).max(1) as u32;
    let orb_h = ((lay.orb.h as i64 * scale as i64) >> 16).max(1) as u32;
    let orb = Rect::new(
        lay.orb.x + (lay.orb.w as i32 - orb_w as i32) / 2,
        lay.orb.y + (lay.orb.h as i32 - orb_h as i32) / 2,
        orb_w,
        orb_h,
    );
    fill_circle(target, orb, settings::token_color(Token::Accent));
    if shared.thinking {
        let phase = (crate::timer::uptime_ms() / 125) % 3;
        for dot in 0..3_i32 {
            let alpha_dot = (dot as u64 + 1 + phase) % 3;
            let radius = if alpha_dot == 0 { 3 } else { 2 };
            fill_circle(
                target,
                Rect::new(
                    lay.orb.x + 7 + dot * 8 - radius,
                    lay.orb.y + 16 - radius,
                    (radius * 2) as u32,
                    (radius * 2) as u32,
                ),
                settings::token_color(Token::AccentContrast),
            );
        }
    }

    let visible = visible_messages(&shared.messages, width, height, shared.scroll);
    for bubble in &visible {
        let background = match bubble.role {
            MessageRole::User => settings::token_color(Token::Accent),
            MessageRole::Assistant => settings::token_color(Token::SurfaceRaised),
        };
        let foreground = match bubble.role {
            MessageRole::User => settings::token_color(Token::AccentContrast),
            MessageRole::Assistant => settings::token_color(Token::TextPrimary),
        };
        fill_bubble(target, bubble.rect, lay.transcript, background);
        for (line_index, line) in bubble.lines.iter().enumerate() {
            let y = bubble.rect.y
                + BUBBLE_PAD_Y
                + line_index as i32 * font_ui::BODY.line_height() as i32;
            if y < lay.transcript.y
                || y + font_ui::BODY.height() as i32 > lay.transcript.y + lay.transcript.h as i32
            {
                continue;
            }
            text::draw_text(
                target,
                bubble.rect.x + BUBBLE_PAD_X,
                y,
                font_ui::BODY,
                Weight::Regular,
                foreground,
                line,
            );
        }
    }

    if shared.messages.is_empty() {
        text::draw_text(
            target,
            lay.transcript.x + 8,
            lay.transcript.y + 16,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextSecondary),
            "Ask the fusionOS mock agent.",
        );
    }

    if shared.listening {
        let position = shared.listening_motion.position().max(0);
        let banner_width = ((150_i64 * position) / FIX_ONE).max(1) as u32;
        let banner = Rect::new(
            lay.transcript.x + 8,
            lay.input.y - 36,
            banner_width,
            28,
        );
        target.fill_rect(
            banner.x,
            banner.y,
            banner.w,
            banner.h,
            settings::token_color(Token::Accent),
        );
        if banner.w >= 100 {
            text::draw_text(
                target,
                banner.x + 10,
                banner.y + 7,
                font_ui::BODY,
                Weight::Medium,
                settings::token_color(Token::AccentContrast),
                "Listening...",
            );
        }
    }

    let sample_x = lay.input.x + lay.input.w as i32 / 2;
    let sample_y = lay.input.y + lay.input.h as i32 / 2;
    let backdrop = target
        .get_pixel(sample_x, sample_y)
        .unwrap_or_else(|| settings::token_color(Token::Bg));
    let luminance = (theme::luminance(backdrop) as i64 * FIX_ONE as i64 / 1_000_000) as Fix;
    let input_glass = glass::render_glass(lay.input, luminance);
    input_glass.draw(target);

    let microphone_scale = if shared.listening {
        FIX_ONE + shared.listening_motion.position().max(0) / 5
    } else {
        FIX_ONE
    };
    let microphone_size = ((lay.microphone.w as i64 * microphone_scale) / FIX_ONE).max(1) as u32;
    let microphone = Rect::new(
        lay.microphone.x + (lay.microphone.w as i32 - microphone_size as i32) / 2,
        lay.microphone.y + (lay.microphone.h as i32 - microphone_size as i32) / 2,
        microphone_size,
        microphone_size,
    );
    fill_circle(
        target,
        microphone,
        settings::token_color(if shared.listening { Token::Accent } else { Token::SurfaceRaised }),
    );
    draw_microphone(
        target,
        lay.microphone,
        settings::token_color(if shared.listening {
            Token::AccentContrast
        } else {
            Token::TextPrimary
        }),
    );

    target.fill_rect(
        lay.send.x,
        lay.send.y,
        lay.send.w,
        lay.send.h,
        settings::token_color(if shared.busy() { Token::SurfaceRaised } else { Token::Accent }),
    );
    text::draw_text(
        target,
        lay.send.x + 9,
        lay.send.y + 8,
        font_ui::BODY,
        Weight::Medium,
        settings::token_color(if shared.busy() {
            Token::TextSecondary
        } else {
            Token::AccentContrast
        }),
        "Send",
    );

    let estimate_color = settings::token_color(Token::TextSecondary);
    draw_approx(target, lay.estimate.x, lay.estimate.y + 12, estimate_color);
    draw_euro(target, lay.estimate.x + 11, lay.estimate.y + 11, estimate_color);
    text::draw_text(
        target,
        lay.estimate.x + 22,
        lay.estimate.y + 8,
        font_ui::BODY,
        Weight::Regular,
        estimate_color,
        "0.03",
    );

    let text_right = lay.estimate.x - 8;
    let text_x = lay.microphone.x + lay.microphone.w as i32 + 8;
    let columns = ((text_right - text_x).max(0) / font_ui::BODY.advance() as i32) as usize;
    let prompt_y = lay.input.y + 15;
    if shared.prompt.is_empty() {
        text::draw_text(
            target,
            text_x,
            prompt_y,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextTertiary),
            "Message...",
        );
    } else {
        text::draw_text(
            target,
            text_x,
            prompt_y,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            prompt_tail(&shared.prompt, columns),
        );
    }
    if shared.prompt_focused {
        let caret_x = text_x
            + (shared.prompt.chars().count().min(columns) as i32 * font_ui::BODY.advance() as i32)
            + 1;
        target.fill_rect(
            caret_x,
            lay.input.y + 12,
            2,
            24,
            settings::token_color(Token::Accent),
        );
    }

    if shared.model_menu_open {
        target.fill_rect(
            lay.model_menu.x,
            lay.model_menu.y,
            lay.model_menu.w,
            lay.model_menu.h,
            settings::token_color(Token::SurfaceRaised),
        );
        for (index, row) in lay.model_rows.iter().enumerate() {
            let choice = ModelChoice::ALL[index];
            if choice == shared.selected_model {
                target.fill_rect(
                    row.x,
                    row.y,
                    3,
                    row.h,
                    settings::token_color(Token::Accent),
                );
            }
            text::draw_text(
                target,
                row.x + 10,
                row.y + 5,
                font_ui::BODY,
                Weight::Regular,
                settings::token_color(Token::TextPrimary),
                choice.name(),
            );
        }
        text::draw_text(
            target,
            lay.credits.x + 4,
            lay.credits.y + 7,
            font_ui::TAB_LABEL,
            Weight::Regular,
            settings::token_color(Token::TextSecondary),
            "Mock prepaid",
        );
        let balance = alloc::format!(
            "{}.{:02}",
            shared.balance_cents / 100,
            shared.balance_cents % 100
        );
        draw_euro(
            target,
            lay.credits.x + 92,
            lay.credits.y + 9,
            settings::token_color(Token::TextPrimary),
        );
        text::draw_text(
            target,
            lay.credits.x + 104,
            lay.credits.y + 4,
            font_ui::BODY,
            Weight::Regular,
            settings::token_color(Token::TextPrimary),
            &balance,
        );
        target.fill_rect(
            lay.top_up.x,
            lay.top_up.y,
            lay.top_up.w,
            lay.top_up.h,
            settings::token_color(Token::Accent),
        );
        text::draw_text(
            target,
            lay.top_up.x + 8,
            lay.top_up.y + 6,
            font_ui::TAB_LABEL,
            Weight::Medium,
            settings::token_color(Token::AccentContrast),
            "Top Up",
        );
    }

    ChatFrame {
        snapshot: snapshot_of(&shared),
        input_glass,
    }
}
