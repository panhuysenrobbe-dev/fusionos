//! Notes store (Part 7.5): the bounded in-memory notebook. The agent's
//! note() tool writes here; the Notes app lists and edits from here.
//! Kernel-side BY DESIGN — acceptance gate 7 ("the Notes app shows a
//! note created via the agent") is only possible when the store is
//! shared state, and the agent runs in kernel context.
//!
//! Bounds are the contract: max 20 notes of 1 KiB each, fixed slots with
//! fixed buffers behind one lock. The in-RAM mutation itself never allocates.
//! Part 8 persistence runs only AFTER that lock is released, so file I/O and
//! its temporary allocations cannot deadlock against a store reader.

use crate::spinlock::IrqSpinLock;
use alloc::vec::Vec;

/// Hard bounds (§2b's "fixed-size array of note slots (max 20, 1 KB each)").
pub const MAX_NOTES: usize = 20;
pub const NOTE_CAP: usize = 1024;

/// One note. `len` bytes of `text` are valid; ids are monotonic, so a
/// higher id is always the newer note (ordering needs no clock).
#[derive(Clone)]
pub struct Note {
    pub id: u32,
    len: usize,
    text: [u8; NOTE_CAP],
}

impl Note {
    /// The note's full text. Writes only ever store valid-UTF-8 prefixes
    /// (create/update truncate at a char boundary), so this cannot fail;
    /// the empty fallback exists only to keep the no-unwrap rule (§9).
    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }

    /// The list-view title: the first line of the text.
    pub fn title(&self) -> &str {
        match self.text().find('\n') {
            Some(i) => &self.text()[..i],
            None => self.text(),
        }
    }

    /// List-view preview length (the app's layout budget for one row).
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotesError {
    /// All MAX_NOTES slots are in use. Visible, never silent (§9) — the
    /// agent answers "my notebook is full", the app shows it.
    Full,
    NoSuchNote,
    /// A persisted id of zero or `u32::MAX` cannot join the monotonic sequence.
    InvalidId,
}

struct Store {
    slots: [Option<Note>; MAX_NOTES],
    next_id: u32,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    // Inline-const repeat: Option<Note> is not Copy (a Note is 1 KiB of
    // buffer), and `const { }` repeats without requiring it.
    slots: [const { None }; MAX_NOTES],
    next_id: 1,
});

/// Copy `text` into a slot, truncating at NOTE_CAP on a CHAR BOUNDARY —
/// a multi-byte sequence is never cut in half, so `text()` stays
/// infallible even for non-ASCII payloads.
fn truncated_len(text: &str) -> usize {
    let mut len = text.len().min(NOTE_CAP);
    while !text.is_char_boundary(len) {
        len -= 1;
    }
    len
}

/// Create a note, returning its id. No allocation; the 21st note is a
/// graceful Err (the §7.5 gate: "the store is bounded").
pub fn create(text: &str) -> Result<u32, NotesError> {
    let mut s = STORE.lock();
    let len = truncated_len(text);
    // Destructure first: `s` is a lock GUARD, so field accesses go through
    // DerefMut, which borrows the whole guard. Splitting the deref into a
    // real &mut Store is what makes the field-disjoint borrows legal.
    let Store { slots, next_id } = &mut *s;
    let Some(slot) = slots.iter_mut().find(|n| n.is_none()) else {
        return Err(NotesError::Full);
    };
    let id = *next_id;
    *next_id += 1;
    let mut buf = [0u8; NOTE_CAP];
    buf[..len].copy_from_slice(&text.as_bytes()[..len]);
    *slot = Some(Note { id, len, text: buf });
    drop(s);
    // Persistence never runs under STORE's lock. The public return type stays
    // unchanged; storage logs an I/O failure without losing the in-RAM note.
    crate::storage::persist_note(id, &text[..len]);
    Ok(id)
}

/// Read a note by id (cloned — callers hold no lock).
pub fn get(id: u32) -> Option<Note> {
    STORE.lock().slots.iter().flatten().find(|n| n.id == id).cloned()
}

/// Read only the newest note. Ids are monotonic, so this is a direct max-id
/// lookup rather than cloning and sorting the whole notebook for one answer.
pub fn latest() -> Option<Note> {
    STORE
        .lock()
        .slots
        .iter()
        .flatten()
        .max_by_key(|note| note.id)
        .cloned()
}

/// Replace a note's text (the editor's save / auto-save-on-back).
pub fn update(id: u32, text: &str) -> Result<(), NotesError> {
    let mut s = STORE.lock();
    let Some(note) = s.slots.iter_mut().flatten().find(|n| n.id == id) else {
        return Err(NotesError::NoSuchNote);
    };
    let len = truncated_len(text);
    note.text = [0u8; NOTE_CAP];
    note.text[..len].copy_from_slice(&text.as_bytes()[..len]);
    note.len = len;
    drop(s);
    crate::storage::persist_note(id, &text[..len]);
    Ok(())
}

/// Every note, newest first. Cloned out under the lock; the Vec is the
/// caller's (tool-call path — never the render path).
pub fn list_newest_first() -> Vec<Note> {
    let mut notes: Vec<Note> = STORE.lock().slots.iter().flatten().cloned().collect();
    notes.sort_by(|a, b| b.id.cmp(&a.id));
    notes
}

pub fn count() -> usize {
    STORE.lock().slots.iter().flatten().count()
}

/// Clear only the volatile store. Boot/remount restore uses this to avoid
/// recursively writing the files it is about to read.
pub(crate) fn clear_memory() {
    let mut s = STORE.lock();
    s.slots = [const { None }; MAX_NOTES];
    s.next_id = 1;
}

/// Restore one persisted note without triggering a persistence hook. Ids are
/// recovered with their text so `create()` continues after the largest id.
pub(crate) fn restore_note(id: u32, text: &str) -> Result<(), NotesError> {
    let mut s = STORE.lock();
    if id == 0
        || id == u32::MAX
        || s.slots.iter().flatten().any(|note| note.id == id)
    {
        return Err(NotesError::InvalidId);
    }
    let len = truncated_len(text);
    let Store { slots, next_id } = &mut *s;
    let Some(slot) = slots.iter_mut().find(|note| note.is_none()) else {
        return Err(NotesError::Full);
    };
    let mut buf = [0u8; NOTE_CAP];
    buf[..len].copy_from_slice(&text.as_bytes()[..len]);
    *slot = Some(Note { id, len, text: buf });
    *next_id = (*next_id).max(id + 1);
    Ok(())
}

/// Reset both RAM and persisted note files. Existing tests use this between
/// cases, so clearing only RAM would leak earlier notes into later cases.
pub fn reset() {
    clear_memory();
    crate::storage::clear_notes();
}
