//! Phase 3 two-track execution engine.
//!
//! Track A owns synchronous structured tool calls. Track B owns asynchronous
//! semantic screen actions. The selector is the only module that combines
//! their outcomes with Procedural preferences.

pub mod selector;
pub mod track_a;
pub mod track_b;
