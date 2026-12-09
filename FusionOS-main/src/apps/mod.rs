//! Shared native-application models and rendering protocols.
//!
//! Opus's Browser commit originally replaced this module root with the Browser
//! implementation, accidentally hiding every pre-existing app model. The
//! Browser now lives in its requested `apps::browser` namespace and the native
//! app exports remain intact.

pub mod ai_chat;
pub mod browser;
pub mod calc_model;
pub mod canvas;
pub mod clock_model;
pub mod files;
pub mod gallery;
pub mod maps;
pub mod memory;
pub mod notes_model;
pub mod notes_store;
pub mod suna;
pub mod terminal_model;
pub mod weather;
