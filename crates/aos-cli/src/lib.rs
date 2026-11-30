//! # aos-cli
//!
//! Single responsibility: the terminal client (ratatui, from M2): submit a request, watch the task
//! graph and per-node spend live, inspect events. Talks to the kernel in-process or to aos-api.
//!
//! Invariants: the CLI reads the API key only to hand it to aos-llm at startup and never prints it.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub mod app;
pub mod approve;
pub mod args;
pub mod render;

/// Where the CLI sends requests. Invariant: `Remote` holds a base URL of a running aos-api.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Target {
    /// Run the kernel inside the CLI process.
    InProcess,
    /// Connect to an aos-api server.
    Remote { url: String },
}
