//! JSON Schema generation for structured output and tool input types.

use serde_json::Value;

/// Schema for `T` in the shape the API accepts: no top-level `$schema`, and
/// `additionalProperties: false` on every object schema that lacks it (including `$defs`).
/// Literal JSON values under `default`, `const`, `enum` and `examples` are left untouched.
pub fn json_schema_for<T: schemars::JsonSchema>() -> Value {
    let mut v = serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("$schema");
    }
    close_objects(&mut v);
    v
}

fn close_objects(v: &mut Value) {
    match v {
        Value::Object(map) => {
            let is_object = match map.get("type") {
                Some(Value::String(t)) => t == "object",
                Some(Value::Array(a)) => a.iter().any(|t| t == "object"),
                _ => false,
            };
            if is_object && !map.contains_key("additionalProperties") {
                map.insert("additionalProperties".into(), Value::Bool(false));
            }
            for (key, child) in map.iter_mut() {
                match key.as_str() {
                    // Literal instance values, not schemas.
                    "default" | "const" | "enum" | "examples" => {}
                    // Maps from names to schemas: a name like `default` is still a schema.
                    "properties" | "patternProperties" | "$defs" | "definitions"
                    | "dependentSchemas" => {
                        if let Value::Object(schemas) = child {
                            schemas.values_mut().for_each(close_objects);
                        }
                    }
                    _ => close_objects(child),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(close_objects),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OutputFormat;
    use schemars::JsonSchema;
    use serde::Serialize;

    #[derive(JsonSchema, Serialize)]
    struct Inner {
        n: u32,
    }

    #[derive(JsonSchema, Serialize)]
    struct Outer {
        name: String,
        inner: Inner,
    }

    #[test]
    fn strips_schema_key_and_closes_objects() {
        let v = json_schema_for::<Outer>();
        assert!(v.get("$schema").is_none());
        assert_eq!(v["additionalProperties"], false);
        let defs = v["$defs"].as_object().unwrap();
        assert!(!defs.is_empty());
        for d in defs.values() {
            assert_eq!(d["additionalProperties"], false);
        }
    }

    #[derive(JsonSchema, Serialize)]
    struct WithMap {
        counts: std::collections::HashMap<String, u32>,
    }

    #[test]
    fn map_additional_properties_kept() {
        let v = json_schema_for::<WithMap>();
        let ap = &v["properties"]["counts"]["additionalProperties"];
        assert!(ap.is_object(), "map value schema overwritten: {ap}");
        assert_eq!(v["additionalProperties"], false);
    }

    #[test]
    fn literal_values_untouched_but_named_properties_closed() {
        let literal = serde_json::json!({"type": "object"});
        let mut v = serde_json::json!({
            "type": "object",
            "properties": {
                "default": {"type": "object", "default": literal.clone()},
                "c": {"const": literal.clone()},
                "e": {"enum": [literal.clone()]},
                "x": {"examples": [literal.clone()]}
            }
        });
        close_objects(&mut v);
        let p = &v["properties"];
        assert_eq!(p["default"]["additionalProperties"], false);
        assert_eq!(p["default"]["default"], literal);
        assert_eq!(p["c"]["const"], literal);
        assert_eq!(p["e"]["enum"][0], literal);
        assert_eq!(p["x"]["examples"][0], literal);
    }

    #[test]
    fn output_format_for_type_serializes() {
        let f = OutputFormat::for_type::<Outer>();
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["type"], "json_schema");
        assert_eq!(v["schema"]["additionalProperties"], false);
        assert!(v["schema"].get("$schema").is_none());
    }
}
