use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

#[derive(Debug, Clone, Copy)]
enum Placement {
    Node,
    Every,
    Only(Kind),
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Number,
    String,
    Array,
    Object,
}

impl Kind {
    fn matches(self, ty: &str) -> bool {
        match self {
            Self::Number => ty == "number" || ty == "integer",
            Self::String => ty == "string",
            Self::Array => ty == "array",
            Self::Object => ty == "object",
        }
    }
}

// Which instances a keyword constrains decides the branch it moves into when a type array splits:
// annotations and unknown keywords stay on the node.
// https://json-schema.org/draft/2020-12/json-schema-validation#section-6
fn placement(keyword: &str) -> Placement {
    match keyword {
        "$dynamicRef" | "$ref" | "allOf" | "anyOf" | "const" | "else" | "enum" | "if" | "not"
        | "oneOf" | "then" => Placement::Every,
        "exclusiveMaximum" | "exclusiveMinimum" | "maximum" | "minimum" | "multipleOf" => {
            Placement::Only(Kind::Number)
        }
        "contentEncoding" | "contentMediaType" | "contentSchema" | "format" | "maxLength"
        | "minLength" | "pattern" => Placement::Only(Kind::String),
        "additionalItems" | "contains" | "items" | "maxContains" | "maxItems" | "minContains"
        | "minItems" | "prefixItems" | "unevaluatedItems" | "uniqueItems" => {
            Placement::Only(Kind::Array)
        }
        "additionalProperties"
        | "dependencies"
        | "dependentRequired"
        | "dependentSchemas"
        | "maxProperties"
        | "minProperties"
        | "patternProperties"
        | "properties"
        | "propertyNames"
        | "required"
        | "unevaluatedProperties" => Placement::Only(Kind::Object),
        _ => Placement::Node,
    }
}

fn applies(keyword: &str, ty: &str) -> bool {
    match placement(keyword) {
        Placement::Node => false,
        Placement::Every => true,
        Placement::Only(kind) => kind.matches(ty),
    }
}

struct Entries<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(EntriesVisitor)
    }
}

struct EntriesVisitor;

impl<'de> Visitor<'de> for EntriesVisitor {
    type Value = Entries<'de>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry::<String, &'de RawValue>()? {
            entries.push(entry);
        }
        Ok(Entries(entries))
    }
}

pub(super) fn split_type_arrays(schema: &str) -> Option<String> {
    rewrite_value(schema)
}

fn rewrite_value(raw: &str) -> Option<String> {
    match raw.trim_start().as_bytes().first() {
        Some(b'{') => rewrite_schema(raw),
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
            let rewritten: Vec<Option<String>> =
                items.iter().map(|item| rewrite_value(item.get())).collect();
            if rewritten.iter().all(Option::is_none) {
                return None;
            }
            let parts: Vec<&str> = items
                .iter()
                .zip(&rewritten)
                .map(|(item, new)| new.as_deref().unwrap_or(item.get()))
                .collect();
            Some(format!("[{}]", parts.join(",")))
        }
        _ => None,
    }
}

fn rewrite_schema(raw: &str) -> Option<String> {
    let Entries(entries) = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    let mut fields = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let rewritten = match key.as_str() {
            "const" | "default" | "enum" | "examples" => None,
            "$defs" | "definitions" | "dependencies" | "dependentSchemas" | "patternProperties"
            | "properties" => rewrite_members(value.get()),
            _ => rewrite_value(value.get()),
        };
        changed |= rewritten.is_some();
        fields.push((key, rewritten.unwrap_or_else(|| value.get().to_owned())));
    }
    match split_node(&fields) {
        Some(split) => Some(split),
        None if changed => render(&fields),
        None => None,
    }
}

fn rewrite_members(raw: &str) -> Option<String> {
    let Entries(entries) = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    let mut fields = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let rewritten = rewrite_value(value.get());
        changed |= rewritten.is_some();
        fields.push((key, rewritten.unwrap_or_else(|| value.get().to_owned())));
    }
    if changed { render(&fields) } else { None }
}

fn split_node(fields: &[(String, String)]) -> Option<String> {
    let (_, types) = fields.iter().find(|(key, _)| key == "type")?;
    let types: Vec<String> = serde_json::from_str(types).ok()?;
    let mut unique: Vec<String> = Vec::with_capacity(types.len());
    for ty in types {
        if !unique.contains(&ty) {
            unique.push(ty);
        }
    }
    match unique.as_slice() {
        [] => None,
        [single] => {
            let single = serde_json::to_string(single).ok()?;
            let fields: Vec<(String, String)> = fields
                .iter()
                .map(|(key, value)| {
                    let value = if key == "type" { &single } else { value };
                    (key.clone(), value.clone())
                })
                .collect();
            render(&fields)
        }
        several => {
            let mut branches = Vec::with_capacity(several.len());
            for ty in several {
                let mut branch = vec![("type".to_owned(), serde_json::to_string(ty).ok()?)];
                branch.extend(fields.iter().filter(|(key, _)| applies(key, ty)).cloned());
                branches.push(render(&branch)?);
            }
            let any_of = format!("[{}]", branches.join(","));
            let node: Vec<(String, String)> = fields
                .iter()
                .filter_map(|(key, value)| {
                    if key == "type" {
                        Some(("anyOf".to_owned(), any_of.clone()))
                    } else if matches!(placement(key), Placement::Node) {
                        Some((key.clone(), value.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            render(&node)
        }
    }
}

fn render(fields: &[(String, String)]) -> Option<String> {
    let mut out = String::from("{");
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(key).ok()?);
        out.push(':');
        out.push_str(value);
    }
    out.push('}');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(schema: &str) -> Option<String> {
        split_type_arrays(schema)
    }

    #[test]
    fn leaves_schemas_without_type_arrays_alone() {
        let schema = r#"{"type": "object", "properties": {"a": {"type": "string", "enum": ["x"]}}, "required": ["a"]}"#;
        assert_eq!(split(schema), None);
    }

    #[test]
    fn collapses_a_single_type_in_place() {
        assert_eq!(
            split(r#"{"description":"d","type":["string"],"minLength":1}"#).as_deref(),
            Some(r#"{"description":"d","type":"string","minLength":1}"#)
        );
    }

    #[test]
    fn splits_a_nullable_scalar_and_keeps_annotations_on_the_node() {
        assert_eq!(
            split(r#"{"description":"Due date","type":["string","null"],"format":"date","enum":["2026-01-01",null],"default":null}"#).as_deref(),
            Some(r#"{"description":"Due date","anyOf":[{"type":"string","format":"date","enum":["2026-01-01",null]},{"type":"null","enum":["2026-01-01",null]}],"default":null}"#)
        );
    }

    #[test]
    fn moves_type_specific_keywords_into_their_branch() {
        assert_eq!(
            split(r#"{"type":["array","object","integer","null"],"items":{"type":"string"},"properties":{"a":{"type":"integer"}},"required":["a"],"minimum":1.50,"x-order":3}"#).as_deref(),
            Some(r#"{"anyOf":[{"type":"array","items":{"type":"string"}},{"type":"object","properties":{"a":{"type":"integer"}},"required":["a"]},{"type":"integer","minimum":1.50},{"type":"null"}],"x-order":3}"#)
        );
    }

    #[test]
    fn dedupes_repeated_types_in_order() {
        assert_eq!(
            split(r#"{"type":["null","string","null"]}"#).as_deref(),
            Some(r#"{"anyOf":[{"type":"null"},{"type":"string"}]}"#)
        );
    }

    #[test]
    fn rewrites_nested_schemas_but_not_data() {
        let schema = r#"{"type":"object","properties":{"default":{"type":["string","null"]},"tags":{"type":"array","items":[{"type":["integer"]}]}},"$defs":{"enum":{"type":["boolean","null"]}},"default":{"type":["kept","as","data"]},"examples":[{"type":["x","y"]}]}"#;
        assert_eq!(
            split(schema).as_deref(),
            Some(
                r#"{"type":"object","properties":{"default":{"anyOf":[{"type":"string"},{"type":"null"}]},"tags":{"type":"array","items":[{"type":"integer"}]}},"$defs":{"enum":{"anyOf":[{"type":"boolean"},{"type":"null"}]}},"default":{"type":["kept","as","data"]},"examples":[{"type":["x","y"]}]}"#
            )
        );
    }

    #[test]
    fn splits_inside_moved_keywords_first() {
        assert_eq!(
            split(r#"{"type":["array","null"],"items":{"type":["string","null"]}}"#).as_deref(),
            Some(
                r#"{"anyOf":[{"type":"array","items":{"anyOf":[{"type":"string"},{"type":"null"}]}},{"type":"null"}]}"#
            )
        );
    }

    #[test]
    fn leaves_type_arrays_it_cannot_read() {
        assert_eq!(split(r#"{"type":[]}"#), None);
        assert_eq!(split(r#"{"type":["string",1]}"#), None);
        assert_eq!(split("true"), None);
        assert_eq!(split("not json"), None);
    }

    #[test]
    fn is_deterministic() {
        let schema =
            r#"{"type":"object","properties":{"due":{"type":["string","null"],"format":"date"}}}"#;
        assert_eq!(split(schema), split(schema));
    }
}
