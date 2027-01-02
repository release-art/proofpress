//! The Rust core of proof-pdf: a strict PDF reader and the print checks.
//!
//! The modules follow the eight tiers of `docs/notes/rust-architecture.md`, which in turn follow ISO 32000-2: each tier
//! publishes events to listeners, and the checks are listeners on the last ones.

pub mod findings;
pub mod pipeline;

pub mod checks;
#[cfg(feature = "cli")]
pub mod cli;
mod common;
pub mod content;
pub mod dieline;
pub mod document;
#[cfg(feature = "extract")]
pub mod extract;
mod file;
mod filters;
pub mod graphics;
pub mod pdfa;
#[cfg(feature = "preview")]
pub mod preview;
#[cfg(feature = "python")]
mod python;
pub mod repair;
mod syntax;
pub mod writer;
