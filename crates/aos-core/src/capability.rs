//! Capabilities granted to a node's sandbox and tools (enforced from M6).

use serde::{Deserialize, Serialize};

/// One permission. Invariant: capabilities only grant; absence denies (default-deny).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    /// Read files matching a repo-relative glob.
    Read {
        /// Glob.
        glob: String,
    },
    /// Write files matching a repo-relative glob.
    Write {
        /// Glob.
        glob: String,
    },
    /// Run a program (argv[0]) in the sandbox.
    Exec {
        /// Program name.
        program: String,
    },
    /// Open network connections to a host.
    Network {
        /// Host name.
        host: String,
    },
    /// Call one tool of one MCP server through the credential proxy.
    Mcp {
        /// Server name.
        server: String,
        /// Tool name.
        tool: String,
    },
}

/// The capabilities of one node. Invariant: order-insensitive; duplicates are harmless.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(pub Vec<Capability>);
