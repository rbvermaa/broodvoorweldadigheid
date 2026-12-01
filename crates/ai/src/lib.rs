#![forbid(unsafe_code)]
//! Drafts from a language model (spec "AI features", ADR 0061). The model only reads;
//! every number it returns is copied from the source, and Rust does the arithmetic.
//! A person confirms every result. [`tasks`] keeps each call for audit.

mod client;
mod config;
pub mod recipe;
pub mod tasks;

pub use client::{Client, Error, Failure, Image, Output, Rejected, Reply};
pub use config::{Config, ConfigError, DEFAULT_TIMEOUT};
pub use recipe::{ExtractLine, RecipeExtract, RoleHint, Unit};
