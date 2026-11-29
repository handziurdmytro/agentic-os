---
id: schema-closing-skips-literal-values
type: gotcha
title: Closing schemas must not treat literal values or property names as keywords
summary: json_schema_for closes objects recursively; a naive skip of default/enum/const keys either recurses into literal values or misses a property named "default". Handled per key class.
tags: [gotcha, schema, structured-output, aos-llm]
related: [adr-0006-structured-output-over-forced-tools, forward-compatible-serde]
sources: [crates/aos-llm/src/schema.rs::json_schema_for, crates/aos-llm/src/schema.rs::close_objects, crates/aos-llm/src/schema.rs::tests::literal_values_untouched_but_named_properties_closed, crates/aos-llm/src/schema.rs::tests::map_additional_properties_kept, tasks/T-0004.json]
status: active
confidence: verified
last_verified: 2026-11-29@e330ad5
---
**Symptom:** a structured-output schema sent to the API either contains a literal `default`/`enum`
value that was rewritten, or an object with a property named `default` (or `const`, `enum`, `examples`)
is left open (no `additionalProperties: false`).

**Cause:** JSON Schema keywords and user property names share the same key space. A walker that
checks key names alone cannot tell `{"default": {...schema...}}` (a property named default inside
`properties`) from `{"default": 5}` (a keyword whose value is an instance). Schemars also emits maps
from names to schemas (`properties`, `$defs`, `patternProperties`) and `HashMap<String, V>` as
`additionalProperties: <schema>`, which must not be overwritten.

**Fix:** `schema.rs::close_objects` skips the value of the literal keys (`default`, `const`, `enum`,
`examples`) entirely. For name->schema maps (`properties`, `patternProperties`, `$defs`, `definitions`,
`dependentSchemas`) it walks every value, so a property named like a keyword is still closed. An
existing `additionalProperties` is kept, never replaced.

**Detect earlier:** the two tests above (`literal_values_untouched_but_named_properties_closed`,
`map_additional_properties_kept`) fail on either naive version. Add a case when a new schemars
release emits a new name->schema map.
