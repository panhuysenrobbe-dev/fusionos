//! ATLAS positioning fixtures and S4 gap bridging.
//!
//! Commit 2 generates streams from Commit 1 entities. It does not claim real
//! GNSS, V2X, IMU hardware, or physical-vehicle validation.

pub mod dead_reckon;
pub mod gnss_fixture;
pub mod v2x_fixture;
