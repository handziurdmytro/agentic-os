//! Strict-subset check for hand-written tool input schemas (aos-llm sends tools `strict: true`).

use serde_json::Value;

const ALLOWED: &[&str] = &[
    "type",
    "properties",
    "required",
    "description",
    "additionalProperties",
    "items",
    "enum",
];

/// Check that `schema` is a closed top-level object using only the allowed keywords, recursively.
pub fn check_strict_schema(schema: &Value) -> Result<(), String> {
    let obj = schema.as_object().ok_or("schema must be an object")?;
    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err("top-level type must be \"object\"".into());
    }
    check_node(schema, "$")
}

fn check_node(node: &Value, at: &str) -> Result<(), String> {
    let obj = node
        .as_object()
        .ok_or_else(|| format!("{at}: schema node must be an object"))?;
    for k in obj.keys() {
        if !ALLOWED.contains(&k.as_str()) {
            return Err(format!("{at}: keyword `{k}` is not allowed"));
        }
    }
    if obj.get("type").and_then(Value::as_str) == Some("object")
        && obj.get("additionalProperties") != Some(&Value::Bool(false))
    {
        return Err(format!("{at}: object must set additionalProperties: false"));
    }
    if let Some(props) = obj.get("properties") {
        let props = props
            .as_object()
            .ok_or_else(|| format!("{at}: properties must be an object"))?;
        for (name, sub) in props {
            check_node(sub, &format!("{at}.{name}"))?;
        }
    }
    if let Some(items) = obj.get("items") {
        check_node(items, &format!("{at}[]"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_closed_object() {
        let s = json!({"type":"object","additionalProperties":false,"required":["p"],
            "properties":{"p":{"type":"string","description":"d"},
            "l":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{}}},
            "e":{"type":"string","enum":["a","b"]}}});
        assert_eq!(check_strict_schema(&s), Ok(()));
    }

    #[test]
    fn rejects_open_object_and_unknown_keyword() {
        let open = json!({"type":"object","properties":{}});
        assert!(check_strict_schema(&open).is_err());
        let nested_open = json!({"type":"object","additionalProperties":false,
            "properties":{"o":{"type":"object","properties":{}}}});
        assert!(check_strict_schema(&nested_open).is_err());
        let kw = json!({"type":"object","additionalProperties":false,
            "properties":{"n":{"type":"integer","minimum":0}}});
        assert!(check_strict_schema(&kw).is_err());
        assert!(check_strict_schema(&json!({"type":"string"})).is_err());
    }
}
