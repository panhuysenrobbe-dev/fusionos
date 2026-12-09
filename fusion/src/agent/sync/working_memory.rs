//! Handle-only cross-device continuity over Commit 1 Working memory.
//!
//! `transfer_handle` writes a source request and target receipt into device-
//! scoped records in the existing Working layer. Its encoded transfer contains
//! metadata only. `fetch` is a second explicit operation: it starts and finishes
//! a Commit 0 egress request before the mock peer can materialize any bytes.

use super::mock_peer::{self, PeerError};
use crate::agent::egress::{
    self, EgressError, PayloadType, RequestStatus,
};
use crate::agent::memory::working::{self, WorkingError};
use crate::agent::wire::mock_server;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const MAX_HANDLE_TRANSFER_BYTES: usize = 1_024;
const MAX_FIELD_BYTES: usize = 64;

/// The complete resource capability transferred between simulated devices.
/// There is no payload slice, payload length prefix, or resource cache here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Handle {
    pub device_id: String,
    pub resource_kind: String,
    pub opaque_id: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandleTransfer {
    pub task_id: String,
    pub source_device: String,
    pub target_device: String,
    pub handle: Handle,
    pub byte_count: usize,
}

impl HandleTransfer {
    /// Deterministic metadata representation used by the size contract test.
    /// Fields are restricted to ASCII tokens, so no unbounded escaping occurs.
    pub fn encoded(&self) -> String {
        format!(
            "{{\"task_id\":\"{}\",\"source_device\":\"{}\",\"target_device\":\"{}\",\"handle\":{{\"device_id\":\"{}\",\"resource_kind\":\"{}\",\"opaque_id\":{}}},\"byte_count\":{}}}",
            self.task_id,
            self.source_device,
            self.target_device,
            self.handle.device_id,
            self.handle.resource_kind,
            self.handle.opaque_id,
            self.byte_count,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncError {
    InvalidInput,
    TransferTooLarge,
    Working(WorkingError),
    Peer(PeerError),
    Egress(EgressError),
    RequestIncomplete,
    RequestAborted,
}

impl From<WorkingError> for SyncError {
    fn from(error: WorkingError) -> Self {
        Self::Working(error)
    }
}

impl From<PeerError> for SyncError {
    fn from(error: PeerError) -> Self {
        Self::Peer(error)
    }
}

impl From<EgressError> for SyncError {
    fn from(error: EgressError) -> Self {
        Self::Egress(error)
    }
}

/// Publish only a deterministic resource recipe to the in-memory peer. This
/// does not create Working state, transfer a handle, or expose payload bytes.
pub fn publish_resource(
    device_id: &str,
    resource_kind: &str,
    opaque_id: u64,
    byte_count: usize,
) -> Result<Handle, SyncError> {
    if !valid_token(device_id) || !valid_token(resource_kind) || opaque_id == 0 || byte_count == 0 {
        return Err(SyncError::InvalidInput);
    }
    let handle = Handle {
        device_id: String::from(device_id),
        resource_kind: String::from(resource_kind),
        opaque_id,
    };
    mock_peer::publish(handle.clone(), byte_count)?;
    Ok(handle)
}

/// Transfer a handle and record both sides in the one existing Working layer.
/// No egress request or peer fetch occurs on this path, even for a 10 MB resource.
pub fn transfer_handle(
    task_id: &str,
    source_device: &str,
    target_device: &str,
    handle: &Handle,
    byte_count: usize,
    now_ms: u64,
) -> Result<HandleTransfer, SyncError> {
    if !valid_token(task_id)
        || !valid_token(source_device)
        || !valid_token(target_device)
        || source_device == target_device
        || handle.device_id != source_device
        || !valid_token(&handle.resource_kind)
        || handle.opaque_id == 0
        || byte_count == 0
    {
        return Err(SyncError::InvalidInput);
    }
    let transfer = HandleTransfer {
        task_id: String::from(task_id),
        source_device: String::from(source_device),
        target_device: String::from(target_device),
        handle: handle.clone(),
        byte_count,
    };
    if transfer.encoded().len() >= MAX_HANDLE_TRANSFER_BYTES {
        return Err(SyncError::TransferTooLarge);
    }

    working::begin_task_for_device(source_device, task_id, "requested handle", now_ms)?;
    if let Err(error) = attach(source_device, &transfer, now_ms) {
        working::end_task_for_device(source_device, task_id);
        return Err(error);
    }
    if let Err(error) = working::begin_task_for_device(
        target_device,
        task_id,
        "received handle",
        now_ms,
    ) {
        working::end_task_for_device(source_device, task_id);
        return Err(error.into());
    }
    if let Err(error) = attach(target_device, &transfer, now_ms) {
        working::end_task_for_device(source_device, task_id);
        working::end_task_for_device(target_device, task_id);
        return Err(error);
    }
    Ok(transfer)
}

fn attach(device_id: &str, transfer: &HandleTransfer, now_ms: u64) -> Result<(), SyncError> {
    working::attach_cross_device_for_device(
        device_id,
        &transfer.handle.device_id,
        &transfer.handle.resource_kind,
        transfer.handle.opaque_id,
        transfer.byte_count,
        now_ms,
    )?;
    Ok(())
}

/// Explicit second request. Egress refusal or abort returns before mock_peer's
/// fetch counter or deterministic payload generator can be touched.
pub fn fetch(handle: &Handle, now_ms: u64) -> Result<Vec<u8>, SyncError> {
    let byte_count = mock_peer::resource_size(handle)?;
    let request_id = egress::begin_request(
        PayloadType::CrossDeviceResource,
        byte_count,
        now_ms,
        1,
    )?;
    match egress::poll_request(request_id, now_ms.saturating_add(1))? {
        RequestStatus::Completed { .. } => Ok(mock_peer::fetch(handle)?),
        RequestStatus::InFlight { .. } => Err(SyncError::RequestIncomplete),
        RequestStatus::Aborted { .. } => Err(SyncError::RequestAborted),
    }
}

/// Clear the matching source request and target receipt in Working memory.
/// Cleanup bypasses the Working gate by design and cannot clear a different task.
pub fn end_task(transfer: &HandleTransfer) -> (bool, bool) {
    (
        working::end_task_for_device(&transfer.source_device, &transfer.task_id),
        working::end_task_for_device(&transfer.target_device, &transfer.task_id),
    )
}

pub fn reset() {
    working::reset();
    mock_peer::reset();
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FIELD_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && mock_server::validate_task_id(value).is_ok()
}
