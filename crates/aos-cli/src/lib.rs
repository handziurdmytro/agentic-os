#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub mod app;
pub mod approve;
pub mod args;
pub mod render;
pub mod ui;

/// Invariant: `Remote` holds the base URL of an aos-api server (unchecked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Target {
    InProcess,
    Remote { url: String },
}
