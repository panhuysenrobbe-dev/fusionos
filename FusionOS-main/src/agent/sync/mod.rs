//! Single-device cross-device continuity simulation.
//!
//! The second device is an in-memory mock peer. There are no sockets, threads,
//! or background transfers; callers explicitly transfer handles, fetch, and
//! end tasks.

pub mod mock_peer;
pub mod working_memory;
