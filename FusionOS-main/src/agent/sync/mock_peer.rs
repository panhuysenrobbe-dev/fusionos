//! Deterministic in-memory resource peer; no sockets, threads, or wall clock.
//!
//! A published resource is represented by its handle, length, and deterministic
//! byte recipe. Payload bytes are materialized only by `fetch`, which is visible
//! exclusively to the sync parent so callers cannot bypass its egress gate.

use super::working_memory::Handle;
use crate::spinlock::IrqSpinLock;
use alloc::vec::Vec;

const MAX_RESOURCES: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerError {
    InvalidInput,
    Capacity,
    AlreadyPublished,
    NotFound,
}

#[derive(Clone)]
struct Resource {
    handle: Handle,
    byte_count: usize,
}

#[derive(Default)]
struct PeerState {
    resources: Vec<Resource>,
    fetch_count: usize,
}

static PEER: IrqSpinLock<PeerState> = IrqSpinLock::new(PeerState {
    resources: Vec::new(),
    fetch_count: 0,
});

pub(super) fn publish(handle: Handle, byte_count: usize) -> Result<(), PeerError> {
    if byte_count == 0 {
        return Err(PeerError::InvalidInput);
    }
    let mut peer = PEER.lock();
    if peer
        .resources
        .iter()
        .any(|resource| resource.handle == handle)
    {
        return Err(PeerError::AlreadyPublished);
    }
    if peer.resources.len() >= MAX_RESOURCES {
        return Err(PeerError::Capacity);
    }
    peer.resources.push(Resource { handle, byte_count });
    Ok(())
}

pub(super) fn resource_size(handle: &Handle) -> Result<usize, PeerError> {
    PEER.lock()
        .resources
        .iter()
        .find(|resource| resource.handle == *handle)
        .map(|resource| resource.byte_count)
        .ok_or(PeerError::NotFound)
}

/// Materialize the deterministic payload only after working_memory completes
/// the separate Commit 0 egress request. No bytes are returned by publication,
/// handle transfer, Working-memory snapshots, or metadata lookup.
pub(super) fn fetch(handle: &Handle) -> Result<Vec<u8>, PeerError> {
    let byte_count = {
        let mut peer = PEER.lock();
        let resource = peer
            .resources
            .iter()
            .find(|resource| resource.handle == *handle)
            .ok_or(PeerError::NotFound)?;
        let byte_count = resource.byte_count;
        peer.fetch_count = peer.fetch_count.saturating_add(1);
        byte_count
    };
    let mut payload = Vec::with_capacity(byte_count);
    for index in 0..byte_count {
        payload.push((index as u8).wrapping_add(handle.opaque_id as u8));
    }
    Ok(payload)
}

pub fn fetch_count() -> usize {
    PEER.lock().fetch_count
}

pub(super) fn reset() {
    *PEER.lock() = PeerState::default();
}
