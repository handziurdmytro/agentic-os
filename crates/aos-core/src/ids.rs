//! Opaque string ids.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Creates an id. Fails on an empty string.
            pub fn new(raw: impl Into<String>) -> crate::Result<Self> {
                let raw = raw.into();
                if raw.is_empty() {
                    return Err(crate::Error::EmptyId(stringify!($name)));
                }
                Ok(Self(raw))
            }

            /// The raw id.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = crate::Error;
            fn try_from(raw: String) -> crate::Result<Self> {
                Self::new(raw)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    /// One user request. Invariant: non-empty; unique within a deployment.
    RequestId
);
id_type!(
    /// One task node of a [`crate::TaskGraph`]. Invariant: non-empty; unique within its graph.
    NodeId
);
id_type!(
    /// One append-only session log (one node attempt or one interactive session).
    /// Invariant: non-empty; unique within a deployment; never reused.
    SessionId
);
id_type!(
    /// One attempt at a node (a fresh conversation on one model). Invariant: non-empty;
    /// unique within its node.
    AttemptId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_id_is_rejected_on_construct_and_deserialize() {
        assert_eq!(NodeId::new(""), Err(crate::Error::EmptyId("NodeId")));
        assert!(serde_json::from_str::<NodeId>("\"\"").is_err());
        let id: NodeId = serde_json::from_str("\"n1\"").unwrap();
        assert_eq!(id.as_str(), "n1");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"n1\"");
    }
}
