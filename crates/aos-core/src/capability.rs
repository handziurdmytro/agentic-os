use serde::{Deserialize, Serialize};

/// Capabilities only grant; absence denies (default-deny). Not enforced before M6. (unchecked)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    /// Repo-relative glob.
    Read { glob: String },
    /// Repo-relative glob.
    Write { glob: String },
    /// `argv[0]` only, not a shell command.
    Exec { program: String },
    /// Outbound connections to this host.
    Network { host: String },
    /// One tool of one server, called through the credential proxy.
    Mcp { server: String, tool: String },
}

/// Order-insensitive; duplicates are harmless. (unchecked)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(pub Vec<Capability>);
