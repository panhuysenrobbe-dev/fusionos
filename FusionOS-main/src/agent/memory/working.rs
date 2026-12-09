//! Working: ephemeral current-task state and metadata-only cross-device handles.
//!
//! No peer payload is stored here. The original single-device API uses the
//! `local` context; the sync runtime may keep source and target contexts in
//! this same bounded store. Cleanup is gate-independent so stale private state
//! cannot survive task end after the Working layer is disabled.

use super::{contains_ci, cursor, LayerOutput, MemoryMatch, MemoryResult, Query, QueryControl};
use crate::agent::egress::{self, MemoryLayer};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_TEXT_BYTES: usize = 2_048;
const MAX_DEVICE_CONTEXTS: usize = 8;
const LOCAL_DEVICE_ID: &str = "local";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CrossDeviceHandle {
    pub id: u64,
    pub peer: String,
    pub resource: String,
    pub byte_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkingTask {
    pub device_id: String,
    pub task_id: String,
    pub state: String,
    pub cross_device: Option<CrossDeviceHandle>,
    pub updated_at_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkingError {
    Disabled,
    InvalidInput,
    NoActiveTask,
    Capacity,
    NotFound,
}

struct Store {
    current: Vec<WorkingTask>,
    next_handle_id: u64,
}

static STORE: IrqSpinLock<Store> = IrqSpinLock::new(Store {
    current: Vec::new(),
    next_handle_id: 1,
});

pub fn reset() {
    *STORE.lock() = Store {
        current: Vec::new(),
        next_handle_id: 1,
    };
}

fn enabled() -> Result<(), WorkingError> {
    if egress::memory_gate(MemoryLayer::Working) {
        Ok(())
    } else {
        Err(WorkingError::Disabled)
    }
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES
}

pub fn begin_task(task_id: &str, state: &str, now_ms: u64) -> Result<(), WorkingError> {
    begin_task_for_device(LOCAL_DEVICE_ID, task_id, state, now_ms)
}

/// Begin or replace one device's current task without disturbing the other
/// simulated device. Both records remain in the Commit 1 Working layer.
pub fn begin_task_for_device(
    device_id: &str,
    task_id: &str,
    state: &str,
    now_ms: u64,
) -> Result<(), WorkingError> {
    enabled()?;
    if !valid(device_id) || !valid(task_id) || !valid(state) {
        return Err(WorkingError::InvalidInput);
    }
    let task = WorkingTask {
        device_id: String::from(device_id.trim()),
        task_id: String::from(task_id.trim()),
        state: String::from(state.trim()),
        cross_device: None,
        updated_at_ms: now_ms,
    };
    let mut store = STORE.lock();
    if let Some(index) = store
        .current
        .iter()
        .position(|current| current.device_id == task.device_id)
    {
        store.current[index] = task;
        return Ok(());
    }
    if store.current.len() >= MAX_DEVICE_CONTEXTS {
        return Err(WorkingError::Capacity);
    }
    store.current.push(task);
    Ok(())
}

pub fn update_state(state: &str, now_ms: u64) -> Result<(), WorkingError> {
    enabled()?;
    if !valid(state) {
        return Err(WorkingError::InvalidInput);
    }
    let mut store = STORE.lock();
    let task = store
        .current
        .iter_mut()
        .find(|task| task.device_id == LOCAL_DEVICE_ID)
        .ok_or(WorkingError::NoActiveTask)?;
    task.state = String::from(state.trim());
    task.updated_at_ms = now_ms;
    Ok(())
}

/// Attach only a handle and byte count. The caller must perform any separately
/// gated fetch; a large resource never becomes a Working-memory payload.
pub fn attach_cross_device(
    peer: &str,
    resource: &str,
    byte_count: usize,
    now_ms: u64,
) -> Result<CrossDeviceHandle, WorkingError> {
    enabled()?;
    let opaque_id = {
        let mut store = STORE.lock();
        let id = store.next_handle_id;
        store.next_handle_id = store.next_handle_id.wrapping_add(1).max(1);
        id
    };
    attach_cross_device_for_device(
        LOCAL_DEVICE_ID,
        peer,
        resource,
        opaque_id,
        byte_count,
        now_ms,
    )
}

/// Attach an existing opaque handle to one device context. The opaque ID is
/// preserved across source and target; no resource bytes are accepted here.
pub fn attach_cross_device_for_device(
    device_id: &str,
    peer: &str,
    resource: &str,
    opaque_id: u64,
    byte_count: usize,
    now_ms: u64,
) -> Result<CrossDeviceHandle, WorkingError> {
    enabled()?;
    if !valid(device_id) || !valid(peer) || !valid(resource) || opaque_id == 0 || byte_count == 0 {
        return Err(WorkingError::InvalidInput);
    }
    let handle = CrossDeviceHandle {
        id: opaque_id,
        peer: String::from(peer.trim()),
        resource: String::from(resource.trim()),
        byte_count,
    };
    let mut store = STORE.lock();
    let task = store
        .current
        .iter_mut()
        .find(|task| task.device_id == device_id.trim())
        .ok_or(WorkingError::NoActiveTask)?;
    task.cross_device = Some(handle.clone());
    task.updated_at_ms = now_ms;
    Ok(handle)
}

pub fn current() -> Option<WorkingTask> {
    current_for_device(LOCAL_DEVICE_ID)
}

pub fn current_for_device(device_id: &str) -> Option<WorkingTask> {
    if !egress::memory_gate(MemoryLayer::Working) {
        return None;
    }
    STORE
        .lock()
        .current
        .iter()
        .find(|task| task.device_id == device_id)
        .cloned()
}

/// Finish the original local task. This cleanup is intentionally gate-independent.
pub fn end_task() -> bool {
    let mut store = STORE.lock();
    let Some(index) = store
        .current
        .iter()
        .position(|task| task.device_id == LOCAL_DEVICE_ID)
    else {
        return false;
    };
    store.current.remove(index);
    true
}

/// End a matching task on one device. A stale completion cannot clear a newer
/// task with a different ID, and disabling Working never blocks cleanup.
pub fn end_task_for_device(device_id: &str, task_id: &str) -> bool {
    let mut store = STORE.lock();
    let Some(index) = store
        .current
        .iter()
        .position(|task| task.device_id == device_id && task.task_id == task_id)
    else {
        return false;
    };
    store.current.remove(index);
    true
}

/// Commit 8 file-scope deviation: enumerate every live device context rather
/// than only the local task. This is a gated, read-only browser snapshot.
pub fn list() -> Vec<WorkingTask> {
    if !egress::memory_gate(MemoryLayer::Working) {
        return Vec::new();
    }
    STORE.lock().current.clone()
}

/// R4 inspection removes exactly the selected device/task pair. Cleanup is
/// gate-independent and cannot accidentally clear a newer task with another ID.
pub fn remove_task(device_id: &str, task_id: &str) -> Result<WorkingTask, WorkingError> {
    let mut store = STORE.lock();
    let index = store
        .current
        .iter()
        .position(|task| task.device_id == device_id && task.task_id == task_id)
        .ok_or(WorkingError::NotFound)?;
    Ok(store.current.remove(index))
}

pub(crate) fn query_timed(query: &Query<'_>, control: &QueryControl) -> LayerOutput {
    let mut cursor = cursor(control);
    let mut matches = Vec::new();
    let store = STORE.lock();
    for task in &store.current {
        if !cursor.admit() {
            break;
        }
        let handle_matches = task.cross_device.as_ref().is_some_and(|handle| {
            contains_ci(&handle.peer, query.text) || contains_ci(&handle.resource, query.text)
        });
        if contains_ci(&task.device_id, query.text)
            || contains_ci(&task.task_id, query.text)
            || contains_ci(&task.state, query.text)
            || handle_matches
        {
            matches.push(MemoryMatch::new(
                MemoryLayer::Working,
                MemoryResult::Working(task.clone()),
            ));
        }
    }
    drop(store);
    cursor.finish(matches, false)
}
