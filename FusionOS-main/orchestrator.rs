//! Deterministic prompt → provider routing.
//!
//! `classify_route` is pure: no I/O, no clock, no allocation, no randomness.
//! Rules are applied in this fixed order (first match wins):
//!
//! 1. empty / whitespace-only prompt             -> `Route::Cloud`
//! 2. prompt contains one of `CODE_MARKERS`      -> `Route::Cloud`
//! 3. prompt is longer than `MAX_LOCAL_CHARS`    -> `Route::Cloud`
//! 4. prompt equals one of `LOCAL_EXACT` (ci)    -> `Route::Local`
//! 5. prompt starts with one of `LOCAL_PREFIXES` -> `Route::Local`
//! 6. anything else                              -> `Route::Cloud`

use alloc::string::String;

use super::cloud_provider::CloudProvider;
use super::{IntentCallback, ModelProvider, ProviderError};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    Local,
    Cloud,
}

/// Long context: prompts above this many chars never go to the on-device model.
pub const MAX_LOCAL_CHARS: usize = 64;

/// Code generation markers; any match escalates to the cloud model.
pub const CODE_MARKERS: [&str; 10] = [
    "