//! Settings store (design doc §7, Part 6.6): theme, accent, reduced motion,
//! sound, and display name. The live store is a fixed-size typed blob behind
//! one lock. Part 8 snapshots it after mutations and restores it at boot;
//! persistence never runs while the settings lock is held.
//!
//! Both the OS and apps read through this API — nobody touches the blob
//! directly. Typed accessors for the common cases; a raw key path so
//! "unknown key" is a real, testable error instead of a compile-time
//! impossibility.

use super::theme::{Accent, Theme};
use crate::spinlock::IrqSpinLock;

/// The four settings keys of v1.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Theme,
    Accent,
    ReducedMotion,
    Sound,
}

impl Key {
    /// Raw-key entry point for generic UIs (a settings app enumerates keys
    /// by number). Unknown numbers are an Err, not a panic (§9: no
    /// user-triggered path may panic the kernel).
    pub fn from_raw(raw: u64) -> Result<Key, SettingsError> {
        match raw {
            0 => Ok(Key::Theme),
            1 => Ok(Key::Accent),
            2 => Ok(Key::ReducedMotion),
            3 => Ok(Key::Sound),
            _ => Err(SettingsError::UnknownKey),
        }
    }
}

/// A setting's value, tagged so a key/value type mismatch is an error the
/// caller can log — never a panic, never silent coercion.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Value {
    Theme(Theme),
    Accent(Accent),
    Bool(bool),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsError {
    UnknownKey,
    /// Value variant does not match the key (e.g. Bool for Theme).
    WrongValueType,
}

struct Settings {
    theme: Theme,
    accent: Accent,
    reduced_motion: bool,
    sound: bool,
    /// The user's display name (Part 7.3's greeting). Bounded and inline:
    /// the store stays a fixed-size Copy blob. Not part of the generic
    /// get/set path — a text value has no business in the Copy Value
    /// enum, so name has its own typed accessors below.
    name: [u8; NAME_CAP],
    name_len: usize,
}

/// The greeting name's hard bound (7.3: "name from settings").
pub const NAME_CAP: usize = 24;
/// The default when the user never told us (7.3: default "there").
const DEFAULT_NAME: &[u8] = b"there";

/// A name copied OUT of the store (callers hold no lock). as_str() is
/// infallible: writes only ever store valid-UTF-8 prefixes (set_name
/// truncates at a char boundary).
pub struct NameBuf {
    buf: [u8; NAME_CAP],
    len: usize,
}

impl NameBuf {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("there")
    }
}

impl Settings {
    /// The defaults: dark theme (§2), coral accent (§2), full motion, sound
    /// on, and the fallback greeting name. reset() returns exactly here.
    const fn defaults() -> Self {
        let mut name = [0u8; NAME_CAP];
        // const-compatible copy of DEFAULT_NAME (loops, not slices).
        let mut i = 0;
        while i < DEFAULT_NAME.len() {
            name[i] = DEFAULT_NAME[i];
            i += 1;
        }
        Settings {
            theme: Theme::Dark,
            accent: Accent::Coral,
            reduced_motion: false,
            sound: true,
            name,
            name_len: DEFAULT_NAME.len(),
        }
    }
}

static SETTINGS: IrqSpinLock<Settings> = IrqSpinLock::new(Settings::defaults());

/// A lock-free handoff of every persisted value. The byte layout belongs to
/// `storage`, while this module remains the owner of validation and defaults.
pub(crate) struct SettingsSnapshot {
    pub theme: Theme,
    pub accent: Accent,
    pub reduced_motion: bool,
    pub sound: bool,
    pub name: [u8; NAME_CAP],
    pub name_len: usize,
}

pub(crate) fn snapshot() -> SettingsSnapshot {
    let s = SETTINGS.lock();
    SettingsSnapshot {
        theme: s.theme,
        accent: s.accent,
        reduced_motion: s.reduced_motion,
        sound: s.sound,
        name: s.name,
        name_len: s.name_len,
    }
}

/// Restore validated storage bytes without writing them straight back.
pub(crate) fn restore(snapshot: SettingsSnapshot) {
    *SETTINGS.lock() = Settings {
        theme: snapshot.theme,
        accent: snapshot.accent,
        reduced_motion: snapshot.reduced_motion,
        sound: snapshot.sound,
        name: snapshot.name,
        name_len: snapshot.name_len,
    };
}

/// Simulate an empty RAM store during the remount test, without overwriting
/// the on-disk settings that are about to be reloaded.
pub(crate) fn restore_defaults() {
    *SETTINGS.lock() = Settings::defaults();
}

/// Read one key. Infalible for a valid Key — from_raw is the fallible edge.
pub fn get(key: Key) -> Value {
    let s = SETTINGS.lock();
    match key {
        Key::Theme => Value::Theme(s.theme),
        Key::Accent => Value::Accent(s.accent),
        Key::ReducedMotion => Value::Bool(s.reduced_motion),
        Key::Sound => Value::Bool(s.sound),
    }
}

/// Write one key. A wrong-typed value is logged-by-return (Err), never
/// applied, never panics (§9).
pub fn set(key: Key, value: Value) -> Result<(), SettingsError> {
    let mut s = SETTINGS.lock();
    match (key, value) {
        (Key::Theme, Value::Theme(t)) => s.theme = t,
        (Key::Accent, Value::Accent(a)) => s.accent = a,
        (Key::ReducedMotion, Value::Bool(b)) => s.reduced_motion = b,
        (Key::Sound, Value::Bool(b)) => s.sound = b,
        _ => return Err(SettingsError::WrongValueType),
    }
    drop(s);
    crate::storage::persist_settings();
    Ok(())
}

/// Apply the Reduced Motion preference and notify every native view.
///
/// Motion is visual state too: changing it can settle an in-flight transition,
/// so the native Settings path broadcasts Repaint just like Theme and Accent.
/// The store lock is released before the broadcast, keeping event delivery and
/// any resulting rendering outside the settings critical section.
pub fn set_reduced_motion_with_repaint(enabled: bool) -> Result<(), SettingsError> {
    set(Key::ReducedMotion, Value::Bool(enabled))?;
    super::app::broadcast_event(super::app::UiEvent::Repaint);
    Ok(())
}

/// Restore every key to its default (used by the Settings app and tests).
pub fn reset() {
    *SETTINGS.lock() = Settings::defaults();
    crate::storage::persist_settings();
}

// -- typed convenience accessors (what the OS and apps actually call) -------

pub fn theme() -> Theme {
    match get(Key::Theme) {
        Value::Theme(t) => t,
        _ => unreachable!(), // get() constructs the matching variant
    }
}

pub fn accent() -> Accent {
    match get(Key::Accent) {
        Value::Accent(a) => a,
        _ => unreachable!(),
    }
}

/// Reduced motion (§2 motion rule): when on, EVERY animation snaps to
/// duration 0. The frame clock consults this per animate() call, so a
/// mid-animation toggle affects the next animation, not the current one.
pub fn reduced_motion() -> bool {
    match get(Key::ReducedMotion) {
        Value::Bool(b) => b,
        _ => unreachable!(),
    }
}

pub fn sound() -> bool {
    match get(Key::Sound) {
        Value::Bool(b) => b,
        _ => unreachable!(),
    }
}

/// The user's display name, copied out behind the lock (7.3's greeting).
pub fn name() -> NameBuf {
    let s = SETTINGS.lock();
    NameBuf { buf: s.name, len: s.name_len }
}

/// Set the display name. Truncates at NAME_CAP on a CHAR BOUNDARY — a
/// multi-byte sequence is never cut in half, so as_str() stays
/// infallible. An empty name falls back to the default: "Good evening, "
/// is a bug, "Good evening, there" is the designed fallback (7.3).
pub fn set_name(name: &str) {
    let mut s = SETTINGS.lock();
    let source: &[u8] = if name.trim().is_empty() {
        // DEFAULT_NAME is pure ASCII — always a boundary, always fits.
        DEFAULT_NAME
    } else {
        name.as_bytes()
    };
    let mut len = source.len().min(NAME_CAP);
    while !name.is_char_boundary(len) && source.len() == name.len() {
        len -= 1;
    }
    s.name = [0u8; NAME_CAP];
    s.name[..len].copy_from_slice(&source[..len]);
    s.name_len = len;
    drop(s);
    crate::storage::persist_settings();
}

/// Resolve a semantic token against the CURRENT settings. The one call the
/// compositor and apps make; theme/accent switches take effect on the very
/// next pixel.
pub fn token_color(token: super::theme::Token) -> u32 {
    let s = SETTINGS.lock();
    super::theme::color(s.theme, s.accent, token)
}
