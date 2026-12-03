use std::collections::HashSet;
use std::sync::Arc;

use crate::{Error, Result, Tool, ToolSpec};

/// Invariant: names are unique and match `^[a-zA-Z0-9_-]{1,64}$` (test: src/toolset.rs::tests::duplicate_name_rejected, src/toolset.rs::tests::invalid_name_rejected). No add or remove after construction: changing tools mid-conversation invalidates the prompt cache (unchecked).
#[derive(Clone)]
pub struct ToolSet {
    tools: Vec<Arc<dyn Tool>>,
    specs: Vec<ToolSpec>,
}

fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl ToolSet {
    pub fn new(tools: Vec<Arc<dyn Tool>>) -> Result<ToolSet> {
        let mut seen = HashSet::new();
        let mut specs = Vec::with_capacity(tools.len());
        for t in &tools {
            let spec = t.spec();
            if !valid_name(&spec.name) {
                return Err(Error::InvalidToolName(spec.name));
            }
            if !seen.insert(spec.name.clone()) {
                return Err(Error::DuplicateTool(spec.name));
            }
            specs.push(spec);
        }
        Ok(ToolSet { tools, specs })
    }

    /// Specs in insertion order (test: src/toolset.rs::tests::specs_keep_insertion_order).
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.specs.clone()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.specs
            .iter()
            .position(|s| s.name == name)
            .map(|i| Arc::clone(&self.tools[i]))
    }

    /// Tool names in insertion order (test: src/toolset.rs::tests::specs_keep_insertion_order).
    pub fn names(&self) -> Vec<String> {
        self.specs.iter().map(|s| s.name.clone()).collect()
    }
}

impl std::fmt::Debug for ToolSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolSet")
            .field("names", &self.names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Risk, ToolContext, ToolOutput};
    use aos_core::BoxFuture;

    struct Fake(&'static str);
    impl Tool for Fake {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.to_string(),
                description: String::new(),
                input_schema: serde_json::json!({"type":"object","additionalProperties":false}),
                risk: Risk::ReadOnly,
            }
        }
        fn execute<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _input: serde_json::Value,
        ) -> BoxFuture<'a, Result<ToolOutput>> {
            Box::pin(async {
                Ok(ToolOutput {
                    content: String::new(),
                    is_error: false,
                })
            })
        }
    }

    fn set(names: &[&'static str]) -> Result<ToolSet> {
        ToolSet::new(
            names
                .iter()
                .map(|n| Arc::new(Fake(n)) as Arc<dyn Tool>)
                .collect(),
        )
    }

    #[test]
    fn duplicate_name_rejected() {
        assert!(matches!(set(&["a", "a"]), Err(Error::DuplicateTool(_))));
    }

    #[test]
    fn invalid_name_rejected() {
        assert!(matches!(set(&["bad name"]), Err(Error::InvalidToolName(_))));
        assert!(matches!(set(&[""]), Err(Error::InvalidToolName(_))));
    }

    #[test]
    fn specs_keep_insertion_order() {
        let s = set(&["z", "a_1", "m-x"]).unwrap();
        assert_eq!(s.names(), ["z", "a_1", "m-x"]);
        assert_eq!(s.specs()[1].name, "a_1");
        assert!(s.get("m-x").is_some() && s.get("nope").is_none());
    }
}
