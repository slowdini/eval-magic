//! Google Antigravity (`agy`) harness helpers.
//!
//! `harnesses/antigravity.toml` is the declarative core of the adapter; this
//! module holds only the capability-backed logic that TOML config cannot
//! express — event-stream summary & permission-denial parsing
//! ([`transcript`]) and skill-shadow preflight/resolution ([`skill_shadow`]).

pub mod skill_shadow;
pub mod transcript;
