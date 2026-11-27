//! FastWindow-specific release, packaging and verification protocol.
//!
//! The crate owns every FastWindow app-store domain rule (`fw-app.json` schema,
//! store packaging, offline verification, dependency parity and catalog entry
//! formatting) while delegating GitHub Release and catalog index transactions
//! to the generic `eucli-release` CLI.

pub mod catalog;
pub mod cli;
pub mod common;
pub mod config;
pub mod deps;
pub mod error;
pub mod manifest;
pub mod packager;
pub mod runner;
pub mod verify;
