//! Facts: confirmed, user-editable declarative records encrypted at rest.
//!
//! This early-kernel vault keeps bounded records in memory and encrypts each
//! complete key/value payload with ChaCha20 and a fresh per-write nonce. The
//! fixture key and nonce counter are QEMU/mock scope, not a hardware-backed
//! keystore or persistent Xiaomi Vault implementation. Plaintext exists only
//! in short-lived encode/decode buffers and returned user-visible snapshots.

use super::{contains_ci, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_FACTS: usize = 32;
const MAX_KEY_BYTES: usize = 128;
const MAX_VALUE_BYTES: usize = 1_024;
const VAULT_KEY: [u8; 32] = [
    0x46, 0x75, 0x73, 0x69, 0x6f, 0x6e, 0x4f, 0x53, 0x2d, 0x50, 0x33, 0x2d, 0x51, 0x45, 0x4d, 0x55,
    0x2d, 0x6d, 0x6f, 0x63, 0x6b, 0x2d, 0x76, 0x61, 0x75, 0x6c, 0x74, 0x2d, 0x6b, 0x65, 0x79, 0x21,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirmation {
    Confirmed,
    Denied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FactError {
    Disabled,
    ConfirmationRequired,
    InvalidInput,
    Full,
    NotFound,
    CorruptCiphertext,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fact {
    pub id: u32,
    pub key: String,
    pub value: String,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AtRestFact {
    pub id: u32,
    pub nonce: [u8; 12],
    pub ciphertext: Vec<u8>,
}

#[derive(Clone)]
struct FactRecord {
    id: u32,
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
    updated_at_ms: u64,
}

struct Store {
    records: Vec<FactRecord>,
    next_id: u32,
    next_nonce: u64,
    query_count: u64,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    records: Vec::new(),
    next_id: 1,
    next_nonce: 1,
    query_count: 0,
});

pub fn reset() {
    *STORE.lock() = Store {
        records: Vec::new(),
        next_id: 1,
        next_nonce: 1,
        query_count: 0,
    };
}

fn enabled() -> Result<(), FactError> {
    if egress::memory_gate(MemoryLayer::Facts) {
        Ok(())
    } else {
        Err(FactError::Disabled)
    }
}

/// Create or edit a Fact. Both paths require explicit confirmation; no caller
/// can accidentally write through an unconfirmed default boolean.
pub fn put(
    key: &str,
    value: &str,
    confirmation: Confirmation,
    now_ms: u64,
) -> Result<u32, FactError> {
    enabled()?;
    if confirmation != Confirmation::Confirmed {
        return Err(FactError::ConfirmationRequired);
    }
    let (key, value) = (key.trim(), value.trim());
    if key.is_empty()
        || value.is_empty()
        || key.len() > MAX_KEY_BYTES
        || value.len() > MAX_VALUE_BYTES
    {
        return Err(FactError::InvalidInput);
    }

    let plaintext = encode(key, value);
    let mut store = STORE.lock();
    let existing = store.records.iter().position(|record| {
        decrypt_record(record)
            .map(|fact| fact.key.eq_ignore_ascii_case(key))
            .unwrap_or(false)
    });
    if existing.is_none() && store.records.len() >= MAX_FACTS {
        return Err(FactError::Full);
    }
    let id = match existing {
        Some(index) => store.records[index].id,
        None => {
            let id = store.next_id;
            store.next_id = store.next_id.wrapping_add(1).max(1);
            id
        }
    };
    let nonce = next_nonce(&mut store);
    let record = FactRecord {
        id,
        nonce,
        ciphertext: crypt(&nonce, &plaintext),
        updated_at_ms: now_ms,
    };
    match existing {
        Some(index) => store.records[index] = record,
        None => store.records.push(record),
    }
    Ok(id)
}

pub fn get(id: u32) -> Result<Fact, FactError> {
    enabled()?;
    let store = STORE.lock();
    let record = store
        .records
        .iter()
        .find(|record| record.id == id)
        .ok_or(FactError::NotFound)?;
    decrypt_record(record)
}

pub fn list() -> Result<Vec<Fact>, FactError> {
    enabled()?;
    let store = STORE.lock();
    store.records.iter().map(decrypt_record).collect()
}

/// Audit the stored representation without exposing the vault key or plaintext.
pub fn at_rest(id: u32) -> Result<AtRestFact, FactError> {
    enabled()?;
    let store = STORE.lock();
    let record = store
        .records
        .iter()
        .find(|record| record.id == id)
        .ok_or(FactError::NotFound)?;
    Ok(AtRestFact {
        id: record.id,
        nonce: record.nonce,
        ciphertext: record.ciphertext.clone(),
    })
}

/// Deletion is also a write and therefore follows the same confirmation gate.
pub fn remove(id: u32, confirmation: Confirmation) -> Result<Fact, FactError> {
    enabled()?;
    if confirmation != Confirmation::Confirmed {
        return Err(FactError::ConfirmationRequired);
    }
    let mut store = STORE.lock();
    let index = store
        .records
        .iter()
        .position(|record| record.id == id)
        .ok_or(FactError::NotFound)?;
    let record = store.records.remove(index);
    decrypt_record(&record)
}

pub fn query_count() -> u64 {
    STORE.lock().query_count
}

pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let mut matches = Vec::new();
    let mut store = STORE.lock();
    store.query_count = store.query_count.saturating_add(1);
    for record in &store.records {
        if !cursor.admit() {
            break;
        }
        let Ok(fact) = decrypt_record(record) else {
            continue;
        };
        if contains_ci(&fact.key, query.text) || contains_ci(&fact.value, query.text) {
            matches.push(MemoryMatch::new(
                MemoryLayer::Facts,
                MemoryResult::Fact(fact),
            ));
        }
    }
    drop(store);
    cursor.finish(matches, false)
}

fn next_nonce(store: &mut Store) -> [u8; 12] {
    let serial = store.next_nonce;
    store.next_nonce = store.next_nonce.wrapping_add(1).max(1);
    let mut nonce = [0_u8; 12];
    nonce[..4].copy_from_slice(b"FACT");
    nonce[4..].copy_from_slice(&serial.to_le_bytes());
    nonce
}

fn encode(key: &str, value: &str) -> Vec<u8> {
    let mut plaintext = Vec::with_capacity(2 + key.len() + value.len());
    plaintext.extend_from_slice(&(key.len() as u16).to_le_bytes());
    plaintext.extend_from_slice(key.as_bytes());
    plaintext.extend_from_slice(value.as_bytes());
    plaintext
}

fn decrypt_record(record: &FactRecord) -> Result<Fact, FactError> {
    let plaintext = crypt(&record.nonce, &record.ciphertext);
    if plaintext.len() < 2 {
        return Err(FactError::CorruptCiphertext);
    }
    let key_len = u16::from_le_bytes([plaintext[0], plaintext[1]]) as usize;
    let key_end = 2_usize
        .checked_add(key_len)
        .ok_or(FactError::CorruptCiphertext)?;
    if key_len == 0 || key_len > MAX_KEY_BYTES || key_end >= plaintext.len() {
        return Err(FactError::CorruptCiphertext);
    }
    let key =
        core::str::from_utf8(&plaintext[2..key_end]).map_err(|_| FactError::CorruptCiphertext)?;
    let value =
        core::str::from_utf8(&plaintext[key_end..]).map_err(|_| FactError::CorruptCiphertext)?;
    if value.is_empty() || value.len() > MAX_VALUE_BYTES {
        return Err(FactError::CorruptCiphertext);
    }
    Ok(Fact {
        id: record.id,
        key: String::from(key),
        value: String::from(value),
        updated_at_ms: record.updated_at_ms,
    })
}

/// IETF ChaCha20 with a 96-bit nonce and initial block counter one.
fn crypt(nonce: &[u8; 12], input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut counter = 1_u32;
    for chunk in input.chunks(64) {
        let block = chacha20_block(counter, nonce);
        for (index, byte) in chunk.iter().enumerate() {
            output.push(byte ^ block[index]);
        }
        counter = counter.wrapping_add(1);
    }
    output
}

fn chacha20_block(counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let constants = *b"expand 32-byte k";
    let mut initial = [0_u32; 16];
    for index in 0..4 {
        initial[index] =
            u32::from_le_bytes(constants[index * 4..index * 4 + 4].try_into().unwrap());
    }
    for index in 0..8 {
        initial[4 + index] =
            u32::from_le_bytes(VAULT_KEY[index * 4..index * 4 + 4].try_into().unwrap());
    }
    initial[12] = counter;
    for index in 0..3 {
        initial[13 + index] =
            u32::from_le_bytes(nonce[index * 4..index * 4 + 4].try_into().unwrap());
    }
    let mut state = initial;
    for _ in 0..10 {
        quarter_round(&mut state, 0, 4, 8, 12);
        quarter_round(&mut state, 1, 5, 9, 13);
        quarter_round(&mut state, 2, 6, 10, 14);
        quarter_round(&mut state, 3, 7, 11, 15);
        quarter_round(&mut state, 0, 5, 10, 15);
        quarter_round(&mut state, 1, 6, 11, 12);
        quarter_round(&mut state, 2, 7, 8, 13);
        quarter_round(&mut state, 3, 4, 9, 14);
    }
    let mut output = [0_u8; 64];
    for index in 0..16 {
        let word = state[index].wrapping_add(initial[index]).to_le_bytes();
        output[index * 4..index * 4 + 4].copy_from_slice(&word);
    }
    output
}

fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}
