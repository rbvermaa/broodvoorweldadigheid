#![forbid(unsafe_code)]
//! Drafts from a language model (spec "AI features", ADR 0061). The model only reads;
//! every number it returns is copied from the source, and Rust does the arithmetic.
//! A person confirms every result. [`tasks`] keeps each call for audit.

mod claude;
mod client;
mod config;
mod provider;
pub mod recipe;
mod secret;
pub mod social;
pub mod tasks;

pub use claude::{
    ANTHROPIC_VERSION, CLAUDE_BASE_URL, CLAUDE_DEFAULT_MODEL, ClaudeClient, ClaudeConfig,
    FALLBACK_BETA,
};
pub use client::{Client, Error, Failure, Image, Output, Rejected, Reply, Temperature};
pub use config::{AI, AI2, Config, ConfigError, DEFAULT_TIMEOUT, Vars};
pub use domain::AiProvider;
pub use provider::{
    Choice, GEMINI_BASE_URL, GEMINI_DEFAULT_MODEL, GeminiConfig, Provider, Providers,
};
pub use recipe::{ExtractLine, RecipeExtract, RoleHint, Section, SectionHint, Unit};
pub use secret::ApiKey;
