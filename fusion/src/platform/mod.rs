//! Board and SoC support kept separate from architectural CPU mechanisms.
//!
//! Platform modules may consume validated DTB facts, but architecture code
//! remains responsible for paging, exceptions, and execution-mode transitions.

pub mod png;
pub mod sdm845;
pub mod ui;
