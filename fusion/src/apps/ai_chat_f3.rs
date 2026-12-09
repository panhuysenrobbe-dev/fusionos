//! RISC-V/no_std Native AI App: Chat, Work, and Enterprise.
//!
//! This target-specific port uses fixed-capacity records only. It does not use
//! std, a filesystem, floating point, or an allocator. Model transport is a
//! bounded hook over the platform's existing HTTP/TLS facility; this module
//! does not implement a second network stack or claim that a backend is live.

#![allow(dead_code)]

use crate::font8x8::FONT8X8;
use crate::surface::SurfaceMut;
use crate::theme::{self, Accent, Theme, Token};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

pub const REQUEST_TIMEOUT_MS: u64 = 15_000;
const MAX_MESSAGES: usize = 12;
const MESSAGE_CAP: usize = 384;
const PROMPT_CAP: usize = 192;
const NOTICE_CAP: usize = 384;
const SAVE_CAP: usize = 20 * 1024;
const EXPERT_COUNT: usize = 12;

// ---------------------------------------------------------------------------
// Bounded text and small single-hart cells
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Self { bytes: [0; N], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.bytes.get(..self.len).unwrap_or(&[])).unwrap_or("")
    }

    pub fn is_blank(&self) -> bool {
        self.as_str().chars().all(char::is_whitespace)
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn set(&mut self, value: &str) {
        self.clear();
        let _ = self.push_str(value);
    }

    /// Append complete UTF-8 characters. False means the fixed capacity was
    /// reached; already appended characters remain valid and printable.
    pub fn push_str(&mut self, value: &str) -> bool {
        for character in value.chars() {
            let mut encoded = [0u8; 4];
            let bytes = character.encode_utf8(&mut encoded).as_bytes();
            let Some(end) = self.len.checked_add(bytes.len()) else {
                return false;
            };
            if end > N {
                return false;
            }
            for byte in bytes {
                let Some(slot) = self.bytes.get_mut(self.len) else {
                    return false;
                };
                *slot = *byte;
                self.len += 1;
            }
        }
        true
    }

    pub fn push_char(&mut self, character: char) -> bool {
        let mut encoded = [0u8; 4];
        self.push_str(character.encode_utf8(&mut encoded))
    }

    pub fn pop(&mut self) {
        if self.len == 0 {
            return;
        }
        let mut start = self.len - 1;
        while start > 0
            && self.bytes.get(start).is_some_and(|byte| byte & 0xc0 == 0x80)
        {
            start -= 1;
        }
        self.len = start;
    }
}

impl<const N: usize> Write for Text<N> {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        if self.push_str(value) { Ok(()) } else { Err(fmt::Error) }
    }
}

/// The F3 target is single-hart. The atomic guard also makes accidental
/// re-entry fail closed instead of creating aliased mutable references.
struct Cell<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Cell<T> {}

impl<T> Cell<T> {
    const fn new(value: T) -> Self {
        Self { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    fn with<R>(&self, operation: impl FnOnce(&mut T) -> R) -> Option<R> {
        if self.held.swap(true, Ordering::Acquire) {
            return None;
        }
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let release = Release(&self.held);
        // SAFETY: `held` excludes every other access until `release` drops.
        let output = operation(unsafe { &mut *self.value.get() });
        drop(release);
        Some(output)
    }
}

// ---------------------------------------------------------------------------
// Tabs, model routing, and bounded provider interface
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Tab {
    Chat = 0,
    Work = 1,
    Enterprise = 2,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Chat, Tab::Work, Tab::Enterprise];

    pub const fn label(self) -> &'static str {
        match self {
            Tab::Chat => "Chat",
            Tab::Work => "Work",
            Tab::Enterprise => "Enterprise",
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Tab::Chat),
            1 => Some(Tab::Work),
            2 => Some(Tab::Enterprise),
            _ => None,
        }
    }
}

/// The only model profiles this port can route to. Both are OpenRouter model
/// identifiers; no other provider is represented as configured or usable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    TencentHy4,
    AmazonErgo10,
}

impl Profile {
    pub const fn model(self) -> &'static str {
        match self {
            Profile::TencentHy4 => "tencent/hy4",
            Profile::AmazonErgo10 => "amazon/ergo-1.0",
        }
    }

    pub const fn provider(self) -> &'static str {
        "OpenRouter"
    }

    const fn credential_index(self) -> usize {
        match self {
            Profile::TencentHy4 => 0,
            Profile::AmazonErgo10 => 1,
        }
    }
}

pub const fn routing(tab: Tab) -> Option<(Profile, Profile)> {
    match tab {
        Tab::Chat => Some((Profile::TencentHy4, Profile::AmazonErgo10)),
        Tab::Work => Some((Profile::AmazonErgo10, Profile::TencentHy4)),
        Tab::Enterprise => None,
    }
}

/// Metadata only. Secret key bytes are never stored, formatted, or logged by
/// this module. A zero length means unset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Credential {
    length: usize,
}

impl Credential {
    pub const fn unset() -> Self {
        Self { length: 0 }
    }

    pub const fn is_set(self) -> bool {
        self.length != 0
    }

    pub const fn length(self) -> usize {
        self.length
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendError {
    MissingKey,
    EndpointUnreachable,
    Timeout,
    HttpStatus(u16),
    InvalidResponse,
}

impl BackendError {
    fn write_description(self, output: &mut Text<NOTICE_CAP>) {
        match self {
            BackendError::MissingKey => {
                let _ = output.push_str("missing API key");
            }
            BackendError::EndpointUnreachable => {
                let _ = output.push_str("endpoint unreachable or transport unavailable");
            }
            BackendError::Timeout => {
                let _ = output.push_str("request timed out");
            }
            BackendError::HttpStatus(status) => {
                let _ = write!(output, "OpenRouter returned HTTP {}", status);
            }
            BackendError::InvalidResponse => {
                let _ = output.push_str("empty or invalid model response");
            }
        }
    }
}

pub struct ModelRequest<'a> {
    pub tab: Tab,
    pub profile: Profile,
    pub prompt: &'a str,
    pub credential: Credential,
    /// The transport hook must enforce this bound and return Timeout instead
    /// of waiting indefinitely. No blocking call is made by this module itself.
    pub timeout_ms: u64,
}

pub type BackendHook =
    fn(&ModelRequest<'_>, &mut Text<MESSAGE_CAP>) -> Result<(), BackendError>;

// ---------------------------------------------------------------------------
// Enterprise's explicit 12-expert interface
// ---------------------------------------------------------------------------

pub struct ExpertRequest<'a> {
    pub expert_id: &'static str,
    pub prompt: &'a str,
    pub timeout_ms: u64,
}

pub type ExpertHook =
    fn(&ExpertRequest<'_>, &mut Text<MESSAGE_CAP>) -> Result<(), BackendError>;

#[derive(Clone, Copy)]
pub struct ExpertSpec {
    pub id: &'static str,
    pub name: &'static str,
    /// None is PLACEHOLDER. Some is LIVE only when the installed hook really
    /// executes that expert's backend; no local canned answer qualifies.
    pub hook: Option<ExpertHook>,
}

macro_rules! placeholder_expert {
    ($id:literal, $name:literal) => {
        ExpertSpec { id: $id, name: $name, hook: None }
    };
}

pub static EXPERTS: [ExpertSpec; EXPERT_COUNT] = [
    placeholder_expert!("research", "Research"),
    placeholder_expert!("code", "Code"),
    placeholder_expert!("legal", "Legal"),
    placeholder_expert!("finance", "Finance"),
    placeholder_expert!("medical", "Medical"),
    placeholder_expert!("security", "Security"),
    placeholder_expert!("data", "Data"),
    placeholder_expert!("operations", "Operations"),
    placeholder_expert!("support", "Support"),
    placeholder_expert!("marketing", "Marketing"),
    placeholder_expert!("education", "Education"),
    placeholder_expert!("executive", "Executive"),
];

pub const fn expert_is_live(index: usize) -> bool {
    index < EXPERT_COUNT && EXPERTS[index].hook.is_some()
}

// ---------------------------------------------------------------------------
// Session state and request execution
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Role {
    User = 0,
    Assistant = 1,
    System = 2,
}

impl Role {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Role::User),
            1 => Some(Role::Assistant),
            2 => Some(Role::System),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Role::User => "You",
            Role::Assistant => "AI",
            Role::System => "Status",
        }
    }
}

#[derive(Clone, Copy)]
struct Message {
    role: Role,
    text: Text<MESSAGE_CAP>,
}

impl Message {
    const EMPTY: Self = Self { role: Role::System, text: Text::new() };
}

#[derive(Clone, Copy)]
struct Transcript {
    messages: [Message; MAX_MESSAGES],
    len: usize,
    top: usize,
}

impl Transcript {
    const fn new() -> Self {
        Self { messages: [Message::EMPTY; MAX_MESSAGES], len: 0, top: 0 }
    }

    fn push(&mut self, role: Role, text: &str) {
        let mut message = Message { role, text: Text::new() };
        message.text.set(text);
        if self.len < MAX_MESSAGES {
            if let Some(slot) = self.messages.get_mut(self.len) {
                *slot = message;
                self.len += 1;
            }
        } else {
            for index in 1..MAX_MESSAGES {
                let next = self.messages.get(index).copied().unwrap_or(Message::EMPTY);
                if let Some(slot) = self.messages.get_mut(index - 1) {
                    *slot = next;
                }
            }
            if let Some(slot) = self.messages.get_mut(MAX_MESSAGES - 1) {
                *slot = message;
            }
        }
        self.top = self.len.saturating_sub(1);
    }

    fn scroll(&mut self, delta: i32) {
        let maximum = self.len.saturating_sub(1);
        self.top = if delta < 0 {
            self.top.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            self.top.saturating_add(delta as usize).min(maximum)
        };
    }
}

#[derive(Clone, Copy)]
struct Session {
    active: Tab,
    transcripts: [Transcript; 3],
    prompts: [Text<PROMPT_CAP>; 3],
    notices: [Text<NOTICE_CAP>; 3],
    selected_expert: usize,
    expert_top: usize,
}

impl Session {
    const fn new() -> Self {
        Self {
            active: Tab::Chat,
            transcripts: [Transcript::new(), Transcript::new(), Transcript::new()],
            prompts: [Text::new(), Text::new(), Text::new()],
            notices: [Text::new(), Text::new(), Text::new()],
            selected_expert: 0,
            expert_top: 0,
        }
    }

    fn transcript(&self, tab: Tab) -> &Transcript {
        &self.transcripts[tab as usize]
    }

    fn transcript_mut(&mut self, tab: Tab) -> &mut Transcript {
        &mut self.transcripts[tab as usize]
    }

    fn prompt_mut(&mut self, tab: Tab) -> &mut Text<PROMPT_CAP> {
        &mut self.prompts[tab as usize]
    }

    fn notice_mut(&mut self, tab: Tab) -> &mut Text<NOTICE_CAP> {
        &mut self.notices[tab as usize]
    }
}

struct AiChat {
    session: Session,
    backend: Option<BackendHook>,
    credentials: [Credential; 2],
}

impl AiChat {
    const fn new() -> Self {
        Self {
            session: Session::new(),
            backend: None,
            credentials: [Credential::unset(), Credential::unset()],
        }
    }

    fn complete(
        &self,
        tab: Tab,
        profile: Profile,
        prompt: &str,
        output: &mut Text<MESSAGE_CAP>,
    ) -> Result<(), BackendError> {
        let credential = self.credentials[profile.credential_index()];
        if !credential.is_set() {
            return Err(BackendError::MissingKey);
        }
        let backend = self.backend.ok_or(BackendError::EndpointUnreachable)?;
        let request = ModelRequest {
            tab,
            profile,
            prompt,
            credential,
            timeout_ms: REQUEST_TIMEOUT_MS,
        };
        backend(&request, output)?;
        if output.is_blank() {
            return Err(BackendError::InvalidResponse);
        }
        Ok(())
    }

    fn submit(&mut self, tab: Tab) {
        self.session.active = tab;
        if tab == Tab::Enterprise {
            self.run_expert();
            return;
        }
        let prompt = *self.session.prompt_mut(tab);
        if prompt.is_blank() {
            let mut notice = Text::new();
            let _ = write!(notice, "{}: enter a prompt before Send.", tab.label());
            *self.session.notice_mut(tab) = notice;
            return;
        }
        self.session.prompt_mut(tab).clear();
        self.session.transcript_mut(tab).push(Role::User, prompt.as_str());

        let Some((primary, fallback)) = routing(tab) else {
            return;
        };
        let mut response = Text::new();
        let mut primary_error = None;
        let mut answered = None;

        for (attempt, profile) in [primary, fallback].into_iter().enumerate() {
            response.clear();
            match self.complete(tab, profile, prompt.as_str(), &mut response) {
                Ok(()) => {
                    answered = Some((profile, attempt == 1));
                    break;
                }
                Err(error) if attempt == 0 => primary_error = Some((profile, error)),
                Err(error) => {
                    let mut message = Text::new();
                    let _ = write!(message, "{}: ", tab.label());
                    if let Some((first, first_error)) = primary_error {
                        let _ = write!(message, "{} failed: ", first.model());
                        first_error.write_description(&mut message);
                        let _ = message.push_str("; ");
                    }
                    let _ = write!(message, "fallback {} failed: ", profile.model());
                    error.write_description(&mut message);
                    let _ = message.push_str(". No model response.");
                    self.session.transcript_mut(tab).push(Role::System, message.as_str());
                    *self.session.notice_mut(tab) = message;
                    return;
                }
            }
        }

        if let Some((profile, used_fallback)) = answered {
            let mut notice = Text::new();
            if used_fallback {
                if let Some((first, error)) = primary_error {
                    let _ = write!(notice, "{}: {} failed: ", tab.label(), first.model());
                    error.write_description(&mut notice);
                    let _ = write!(
                        notice,
                        "; fallback {} answered via {}.",
                        profile.model(),
                        profile.provider()
                    );
                }
            } else {
                let _ = write!(
                    notice,
                    "{}: {} answered via {}.",
                    tab.label(),
                    profile.model(),
                    profile.provider()
                );
            }
            self.session.transcript_mut(tab).push(Role::Assistant, response.as_str());
            *self.session.notice_mut(tab) = notice;
        }
    }

    fn run_expert(&mut self) {
        let prompt = *self.session.prompt_mut(Tab::Enterprise);
        if prompt.is_blank() {
            self.session
                .notice_mut(Tab::Enterprise)
                .set("Enterprise: enter a request before Run.");
            return;
        }
        self.session.prompt_mut(Tab::Enterprise).clear();
        self.session
            .transcript_mut(Tab::Enterprise)
            .push(Role::User, prompt.as_str());

        let selected = self.session.selected_expert.min(EXPERT_COUNT - 1);
        let expert = EXPERTS[selected];
        let mut message = Text::new();
        let Some(hook) = expert.hook else {
            let _ = write!(
                message,
                "Enterprise / {}: PLACEHOLDER - no backend hook exists; no response was generated.",
                expert.name
            );
            self.session
                .transcript_mut(Tab::Enterprise)
                .push(Role::System, message.as_str());
            *self.session.notice_mut(Tab::Enterprise) = message;
            return;
        };

        let request = ExpertRequest {
            expert_id: expert.id,
            prompt: prompt.as_str(),
            timeout_ms: REQUEST_TIMEOUT_MS,
        };
        let mut response = Text::new();
        match hook(&request, &mut response) {
            Ok(()) if !response.is_blank() => {
                self.session
                    .transcript_mut(Tab::Enterprise)
                    .push(Role::Assistant, response.as_str());
                let _ = write!(message, "Enterprise / {}: LIVE backend answered.", expert.name);
            }
            Ok(()) => {
                let _ = write!(
                    message,
                    "Enterprise / {}: LIVE backend returned an empty or invalid response.",
                    expert.name
                );
                self.session
                    .transcript_mut(Tab::Enterprise)
                    .push(Role::System, message.as_str());
            }
            Err(error) => {
                let _ = write!(message, "Enterprise / {} failed: ", expert.name);
                error.write_description(&mut message);
                self.session
                    .transcript_mut(Tab::Enterprise)
                    .push(Role::System, message.as_str());
            }
        }
        *self.session.notice_mut(Tab::Enterprise) = message;
    }
}

static APP: Cell<AiChat> = Cell::new(AiChat::new());

pub fn install_backend(hook: Option<BackendHook>) {
    let _ = APP.with(|app| app.backend = hook);
}

/// Record only set/unset and length metadata. The transport retrieves secret
/// material from the OS credential store; it is never passed through this UI.
pub fn set_credential_metadata(profile: Profile, length: Option<usize>) {
    let _ = APP.with(|app| {
        app.credentials[profile.credential_index()] =
            Credential { length: length.unwrap_or(0) };
    });
}

pub fn credential_status(profile: Profile) -> (bool, usize) {
    APP.with(|app| {
        let credential = app.credentials[profile.credential_index()];
        (credential.is_set(), credential.length())
    })
    .unwrap_or((false, 0))
}

// ---------------------------------------------------------------------------
// os_save session codec: bounded, versioned, checksummed, corruption-safe
// ---------------------------------------------------------------------------

pub type SaveHook = fn(&[u8]) -> bool;
pub type LoadHook = fn(&mut [u8]) -> usize;

#[derive(Clone, Copy)]
struct PersistenceHooks {
    save: Option<SaveHook>,
    load: Option<LoadHook>,
}

static HOOKS: Cell<PersistenceHooks> = Cell::new(PersistenceHooks { save: None, load: None });

/// Connect the platform's existing os_save/os_load implementation. Without a
/// host hook, the same serialized save slot remains in RAM, which is enough to
/// survive closing and reopening the app during one boot.
pub fn install_os_save_hooks(save: Option<SaveHook>, load: Option<LoadHook>) {
    let _ = HOOKS.with(|hooks| *hooks = PersistenceHooks { save, load });
}

struct SaveSlot {
    bytes: [u8; SAVE_CAP],
    len: usize,
}

impl SaveSlot {
    const fn new() -> Self {
        Self { bytes: [0; SAVE_CAP], len: 0 }
    }
}

static SAVE: Cell<SaveSlot> = Cell::new(SaveSlot::new());

struct Writer<'a> {
    bytes: &'a mut [u8],
    position: usize,
}

impl Writer<'_> {
    fn write(&mut self, source: &[u8]) -> bool {
        let Some(end) = self.position.checked_add(source.len()) else {
            return false;
        };
        let Some(destination) = self.bytes.get_mut(self.position..end) else {
            return false;
        };
        destination.copy_from_slice(source);
        self.position = end;
        true
    }

    fn u8(&mut self, value: u8) -> bool {
        self.write(&[value])
    }

    fn u16(&mut self, value: usize) -> bool {
        if value > u16::MAX as usize {
            return false;
        }
        self.write(&(value as u16).to_le_bytes())
    }

    fn text<const N: usize>(&mut self, text: &Text<N>) -> bool {
        self.u16(text.len) && self.write(text.bytes.get(..text.len).unwrap_or(&[]))
    }

    fn transcript(&mut self, transcript: &Transcript) -> bool {
        if !self.u8(transcript.len as u8) || !self.u16(transcript.top) {
            return false;
        }
        for message in transcript.messages.iter().take(transcript.len) {
            if !self.u8(message.role as u8) || !self.text(&message.text) {
                return false;
            }
        }
        true
    }
}

fn put32(output: &mut [u8], offset: usize, value: u32) -> bool {
    let Some(end) = offset.checked_add(4) else {
        return false;
    };
    let Some(destination) = output.get_mut(offset..end) else {
        return false;
    };
    destination.copy_from_slice(&value.to_le_bytes());
    true
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut value = 0x811c_9dc5u32;
    for byte in bytes {
        value ^= u32::from(*byte);
        value = value.wrapping_mul(0x0100_0193);
    }
    value
}

fn encode_session(session: &Session, output: &mut [u8]) -> Option<usize> {
    let mut writer = Writer { bytes: output, position: 16 };
    let mut valid = writer.u8(session.active as u8)
        && writer.u16(session.selected_expert)
        && writer.u16(session.expert_top);
    for transcript in &session.transcripts {
        valid = valid && writer.transcript(transcript);
    }
    for prompt in &session.prompts {
        valid = valid && writer.text(prompt);
    }
    if !valid {
        return None;
    }
    let length = writer.position;
    let payload_length = length.checked_sub(16)? as u32;
    let digest = checksum(writer.bytes.get(16..length).unwrap_or(&[]));
    if !writer.write(&[]) {
        return None;
    }
    if writer.bytes.get_mut(0..4).is_none() {
        return None;
    }
    writer.bytes.get_mut(0..4)?.copy_from_slice(b"FACH");
    if !writer.u8_at(4, 1)
        || !put32(writer.bytes, 8, payload_length)
        || !put32(writer.bytes, 12, digest)
    {
        return None;
    }
    Some(length)
}

impl Writer<'_> {
    fn u8_at(&mut self, offset: usize, value: u8) -> bool {
        let Some(slot) = self.bytes.get_mut(offset) else {
            return false;
        };
        *slot = value;
        true
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        let result = self.bytes.get(self.position..end)?;
        self.position = end;
        Some(result)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<usize> {
        let bytes: [u8; 2] = self.take(2)?.try_into().ok()?;
        Some(u16::from_le_bytes(bytes) as usize)
    }

    fn text<const N: usize>(&mut self) -> Option<Text<N>> {
        let length = self.u16()?;
        if length > N {
            return None;
        }
        let bytes = self.take(length)?;
        let value = core::str::from_utf8(bytes).ok()?;
        let mut output = Text::new();
        if !output.push_str(value) {
            return None;
        }
        Some(output)
    }

    fn transcript(&mut self) -> Option<Transcript> {
        let length = self.u8()? as usize;
        let top = self.u16()?;
        if length > MAX_MESSAGES {
            return None;
        }
        let mut transcript = Transcript::new();
        for index in 0..length {
            let role = Role::from_u8(self.u8()?)?;
            let text = self.text()?;
            let slot = transcript.messages.get_mut(index)?;
            *slot = Message { role, text };
        }
        transcript.len = length;
        transcript.top = top.min(length.saturating_sub(1));
        Some(transcript)
    }
}

fn decode_session(bytes: &[u8]) -> Option<Session> {
    if bytes.len() < 16 || bytes.get(0..4)? != b"FACH" || *bytes.get(4)? != 1 {
        return None;
    }
    let length_bytes: [u8; 4] = bytes.get(8..12)?.try_into().ok()?;
    let digest_bytes: [u8; 4] = bytes.get(12..16)?.try_into().ok()?;
    let payload_length = u32::from_le_bytes(length_bytes) as usize;
    let total = payload_length.checked_add(16)?;
    if total != bytes.len() {
        return None;
    }
    if checksum(bytes.get(16..total)?) != u32::from_le_bytes(digest_bytes) {
        return None;
    }

    let mut reader = Reader { bytes: bytes.get(16..total)?, position: 0 };
    let active = Tab::from_u8(reader.u8()?)?;
    let selected_expert = reader.u16()?;
    let expert_top = reader.u16()?;
    if selected_expert >= EXPERT_COUNT {
        return None;
    }
    let mut session = Session::new();
    session.active = active;
    session.selected_expert = selected_expert;
    session.expert_top = expert_top.min(EXPERT_COUNT - 1);
    for index in 0..3 {
        let transcript = reader.transcript()?;
        *session.transcripts.get_mut(index)? = transcript;
    }
    for index in 0..3 {
        let prompt = reader.text()?;
        *session.prompts.get_mut(index)? = prompt;
    }
    if reader.position != reader.bytes.len() {
        return None;
    }
    Some(session)
}

/// Serialize and save the current session. Returns false only for an internal
/// bound failure or a host-side save failure; neither case panics.
pub fn os_save() -> bool {
    let saved = APP.with(|app| {
        SAVE.with(|slot| {
            let Some(length) = encode_session(&app.session, &mut slot.bytes) else {
                return false;
            };
            slot.len = length;
            true
        })
    });
    if saved != Some(Some(true)) {
        return false;
    }
    let hooks = HOOKS.with(|hooks| *hooks).unwrap_or(PersistenceHooks { save: None, load: None });
    if let Some(save) = hooks.save {
        return SAVE
            .with(|slot| save(slot.bytes.get(..slot.len).unwrap_or(&[])))
            .unwrap_or(false);
    }
    true
}

/// Launch/reopen entry. Missing, truncated, non-UTF-8, wrong-version, and bad
/// checksum records all produce an empty session instead of a panic.
pub fn os_load() {
    let hooks = HOOKS.with(|hooks| *hooks).unwrap_or(PersistenceHooks { save: None, load: None });
    if let Some(load) = hooks.load {
        let _ = SAVE.with(|slot| {
            slot.len = 0;
            let length = load(&mut slot.bytes);
            if length <= SAVE_CAP {
                slot.len = length;
            }
        });
    }
    let restored = SAVE.with(|slot| decode_session(slot.bytes.get(..slot.len).unwrap_or(&[])));
    let session = restored.flatten().unwrap_or_else(Session::new);
    let _ = APP.with(|app| app.session = session);
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub enum AppEvent {
    Tap { x: i32, y: i32 },
    Key(char),
    Swipe { dy: i32 },
    Repaint,
}

fn scale(width: i32) -> i32 {
    (width / 360).max(1)
}

fn select_tab(tab: Tab) {
    let _ = APP.with(|app| app.session.active = tab);
}

fn handle_tap(app: &mut AiChat, x: i32, y: i32, width: i32, height: i32) -> bool {
    let k = scale(width);
    if y >= 0 && y < 32 * k {
        let tab_width = (width / 3).max(1);
        let index = (x / tab_width).clamp(0, 2) as usize;
        app.session.active = Tab::ALL[index];
        return true;
    }
    if y >= height - 48 * k {
        if x >= width - 72 * k {
            let tab = app.session.active;
            app.submit(tab);
        }
        return true;
    }
    if app.session.active == Tab::Enterprise {
        let row_height = 24 * k;
        let row = (y - 64 * k) / row_height;
        if row >= 0 {
            let selected = app.session.expert_top.saturating_add(row as usize);
            if selected < EXPERT_COUNT {
                app.session.selected_expert = selected;
                return true;
            }
        }
    }
    false
}

pub fn handle_event(event: AppEvent, width: i32, height: i32) -> bool {
    let handled = APP.with(|app| match event {
        AppEvent::Tap { x, y } => handle_tap(app, x, y, width, height),
        AppEvent::Key('\n' | '\r') => {
            let tab = app.session.active;
            app.submit(tab);
            true
        }
        AppEvent::Key('\x1b') => {
            let tab = app.session.active;
            app.session.prompt_mut(tab).clear();
            true
        }
        AppEvent::Key('\x08' | '\x7f') => {
            let tab = app.session.active;
            app.session.prompt_mut(tab).pop();
            true
        }
        AppEvent::Key(character) if !character.is_control() => {
            let tab = app.session.active;
            app.session.prompt_mut(tab).push_char(character);
            true
        }
        AppEvent::Key(_) => false,
        AppEvent::Swipe { dy } => {
            let tab = app.session.active;
            if tab == Tab::Enterprise {
                let maximum = EXPERT_COUNT - 1;
                app.session.expert_top = if dy < 0 {
                    app.session.expert_top.saturating_sub(dy.unsigned_abs() as usize)
                } else {
                    app.session.expert_top.saturating_add(dy as usize).min(maximum)
                };
                app.session.expert_top = app.session.expert_top.min(maximum);
            } else {
                app.session.transcript_mut(tab).scroll(dy.signum());
            }
            true
        }
        AppEvent::Repaint => true,
    });
    let handled = handled.unwrap_or(false);
    if handled && !matches!(event, AppEvent::Repaint) {
        let _ = os_save();
    }
    handled
}

// ---------------------------------------------------------------------------
// Direct SurfaceMut rendering, the same F3 framebuffer path as the other apps
// ---------------------------------------------------------------------------

fn argb(token: Token) -> u32 {
    theme::color(Theme::Dark, Accent::Coral, token) | 0xff00_0000
}

fn draw_character(
    target: &mut SurfaceMut,
    character: char,
    x: i32,
    y: i32,
    cell: i32,
    color: u32,
) {
    let byte = if character.is_ascii() { character as u8 } else { b'?' };
    let index = (byte.wrapping_sub(0x20) as usize).min(95);
    let Some(glyph) = FONT8X8.get(index) else {
        return;
    };
    for row in 0..8 {
        let bits = glyph.get(row).copied().unwrap_or(0);
        for column in 0..8 {
            if bits & (1 << (7 - column)) == 0 {
                continue;
            }
            target.fill_rect(
                x + column as i32 * cell,
                y + row as i32 * cell,
                cell.max(1) as u32,
                cell.max(1) as u32,
                color,
            );
        }
    }
}

fn draw_string(
    target: &mut SurfaceMut,
    x: i32,
    y: i32,
    cell: i32,
    color: u32,
    value: &str,
) -> i32 {
    let mut pen = x;
    for character in value.chars() {
        if character == '\n' {
            break;
        }
        draw_character(target, character, pen, y, cell, color);
        pen += 8 * cell;
    }
    pen - x
}

fn draw_wrapped(
    target: &mut SurfaceMut,
    x: i32,
    mut y: i32,
    right: i32,
    bottom: i32,
    cell: i32,
    color: u32,
    value: &str,
) -> i32 {
    let advance = 8 * cell;
    let columns = ((right - x) / advance).max(1);
    let mut column = 0;
    for character in value.chars() {
        if character == '\n' || column == columns {
            y += 10 * cell;
            column = 0;
            if character == '\n' {
                continue;
            }
        }
        if y + 8 * cell > bottom {
            return y;
        }
        draw_character(target, character, x + column * advance, y, cell, color);
        column += 1;
    }
    y + 10 * cell
}

fn render(target: &mut SurfaceMut, app: &AiChat) {
    let width = target.width as i32;
    let height = target.height as i32;
    let k = scale(width);
    target.fill_rect(0, 0, target.width, target.height, argb(Token::Bg));
    let tab_width = (width / 3).max(1);
    for (index, tab) in Tab::ALL.iter().copied().enumerate() {
        let active = tab == app.session.active;
        target.fill_rect(
            index as i32 * tab_width,
            0,
            tab_width as u32,
            (32 * k) as u32,
            argb(if active { Token::Accent } else { Token::SurfaceRaised }),
        );
        draw_string(
            target,
            index as i32 * tab_width + 8 * k,
            10 * k,
            k,
            argb(if active { Token::AccentContrast } else { Token::TextPrimary }),
            tab.label(),
        );
    }

    let notice = &app.session.notices[app.session.active as usize];
    let notice_text = if notice.as_str().is_empty() {
        match app.session.active {
            Tab::Chat => "Chat: tencent/hy4 primary; amazon/ergo-1.0 fallback.",
            Tab::Work => "Work: amazon/ergo-1.0 primary; tencent/hy4 fallback.",
            Tab::Enterprise => "Enterprise: experts without hooks are labelled PLACEHOLDER.",
        }
    } else {
        notice.as_str()
    };
    let _ = draw_wrapped(
        target,
        8 * k,
        38 * k,
        width - 8 * k,
        64 * k,
        k,
        argb(Token::TextSecondary),
        notice_text,
    );

    let bottom = height - 52 * k;
    if app.session.active == Tab::Enterprise {
        let row_height = 24 * k;
        for row in 0..EXPERT_COUNT {
            let index = app.session.expert_top + row;
            if index >= EXPERT_COUNT {
                break;
            }
            let y = 64 * k + row as i32 * row_height;
            if y + row_height > bottom {
                break;
            }
            let selected = index == app.session.selected_expert;
            target.fill_rect(
                8 * k,
                y,
                (width - 16 * k).max(0) as u32,
                (row_height - 2 * k) as u32,
                argb(if selected { Token::SurfaceRaised } else { Token::Surface }),
            );
            let expert = EXPERTS[index];
            draw_string(
                target,
                12 * k,
                y + 5 * k,
                k,
                argb(Token::TextPrimary),
                expert.name,
            );
            draw_string(
                target,
                (width / 2).max(120 * k),
                y + 5 * k,
                k,
                argb(if expert_is_live(index) { Token::Success } else { Token::Warning }),
                if expert_is_live(index) { "LIVE" } else { "PLACEHOLDER" },
            );
        }
    } else {
        let transcript = app.session.transcript(app.session.active);
        let mut y = 68 * k;
        for message in transcript.messages.iter().skip(transcript.top) {
            if y >= bottom {
                break;
            }
            draw_string(
                target,
                8 * k,
                y,
                k,
                argb(match message.role {
                    Role::User => Token::Accent,
                    Role::Assistant => Token::TextPrimary,
                    Role::System => Token::Warning,
                }),
                message.role.label(),
            );
            y += 12 * k;
            y = draw_wrapped(
                target,
                12 * k,
                y,
                width - 12 * k,
                bottom,
                k,
                argb(Token::TextPrimary),
                message.text.as_str(),
            ) + 6 * k;
        }
        if transcript.len == 0 {
            draw_string(
                target,
                12 * k,
                76 * k,
                k,
                argb(Token::TextSecondary),
                "No messages. Provider failures appear here, never a crash.",
            );
        }
    }

    target.fill_rect(
        0,
        height - 48 * k,
        target.width,
        (48 * k) as u32,
        argb(Token::SurfaceRaised),
    );
    let prompt = &app.session.prompts[app.session.active as usize];
    let prompt_text = if prompt.as_str().is_empty() {
        if app.session.active == Tab::Enterprise { "Expert request..." } else { "Message..." }
    } else {
        prompt.as_str()
    };
    let _ = draw_wrapped(
        target,
        8 * k,
        height - 38 * k,
        width - 76 * k,
        height - 4 * k,
        k,
        argb(if prompt.as_str().is_empty() { Token::TextTertiary } else { Token::TextPrimary }),
        prompt_text,
    );
    draw_string(
        target,
        width - 64 * k,
        height - 34 * k,
        k,
        argb(Token::Accent),
        if app.session.active == Tab::Enterprise { "Run" } else { "Send" },
    );
}

/// Draw into an existing ARGB8888 framebuffer. Geometry and multiplication are
/// checked before constructing the slice; the caller owns the MMIO allocation.
pub fn render_frame(base: usize, width: usize, height: usize, stride: usize) -> bool {
    let Some(pixel_stride) = stride.checked_div(4) else {
        return false;
    };
    if pixel_stride < width || width == 0 || height == 0 {
        return false;
    }
    let Some(pixels) = pixel_stride.checked_mul(height) else {
        return false;
    };
    // SAFETY: the F3 caller supplies its fx_disp frame and exclusive scanout
    // ownership, exactly as fb.rs and the Maps port do.
    let buffer = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, pixels) };
    let Some(mut target) =
        SurfaceMut::new(width as u32, height as u32, pixel_stride as u32, buffer)
    else {
        return false;
    };
    APP.with(|app| render(&mut target, app)).is_some()
}

/// Restore and enter the app. Reopening uses os_load and therefore recovers the
/// last valid session; a corrupt save starts empty.
pub fn launch_frame(base: usize, width: usize, height: usize, stride: usize) -> bool {
    os_load();
    render_frame(base, width, height, stride)
}

pub fn resume_frame(base: usize, width: usize, height: usize, stride: usize) -> bool {
    render_frame(base, width, height, stride)
}

/// Deterministic framebuffer entry for each tab, useful to the F3 display gate.
pub fn tab_frame(
    tab: Tab,
    base: usize,
    width: usize,
    height: usize,
    stride: usize,
) -> bool {
    select_tab(tab);
    render_frame(base, width, height, stride)
}