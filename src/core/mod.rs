//! The launcher backend: game files, Java, mod loaders, accounts, profiles
//! and launching.
//!
//! Messages and progress go through [`report`]; the terminal implementation
//! of its sink is in `crate::term`.

pub mod arguments;
pub mod assets;
pub mod auth;
pub mod config;
pub mod files;
pub mod http;
pub mod launcher;
pub mod loader;
pub mod profile;
pub mod report;
pub mod rules;
pub mod runtime;
pub mod verify;
pub mod version;
