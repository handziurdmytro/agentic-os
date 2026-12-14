#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub mod app;
pub mod approve;
pub mod args;
pub mod backlog;
pub mod card;
pub mod context;
pub mod distributed;
pub mod gateway;
pub mod kbview;
pub mod mcp;
pub mod render;
pub mod solve;
pub mod stats;
pub mod ui;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Target {
    InProcess,
    Remote { url: String },
}
