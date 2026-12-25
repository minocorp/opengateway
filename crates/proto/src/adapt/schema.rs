use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

#[derive(Debug, Clone, Copy)]
enum Holds {
    Data,
    Schema,
    Schemas,
    Refinements,
}

// Only keywords that hold subschemas are walked, so data and unknown keywords keep their bytes.
// allOf, not and if/then/else only narrow the instance their parent describes, so their
// subschemas take the parent's type rather than one implied by their own keywords.
// https://json-schema.org/draft/2020-12/json-schema-core#section-10
fn holds(keyword: &str) -> Holds {
    match keyword {
        "allOf" | "else" | "if" | "not" | "then" => Holds::Refinements,
        "additionalItems"
        | "additionalProperties"
        | "anyOf"
        | "contains"
        | "contentSchema"
        | "items"
        | "oneOf"
        | "prefixItems"
        | "propertyNames"
        | "unevaluatedItems"
        | "unevaluatedProperties" => Holds::Schema,
        "$defs" | "definitions" | "dependencies" | "dependentSchemas" | "patternProperties"
        | "properties" => Holds::Schemas,
        _ => Holds::Data,
    }
}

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
    fn name(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
        }
    }

    fn matches(self, ty: &str) -> bool {
        match self {
            Self::Number => ty == "number" || ty == "integer",
            Self::String | Self::Array | Self::Object => ty == self.name(),
        }
    }
}

// Which instances a keyword constrains decides the type it implies and the branch it moves into
// when a type array splits: annotations and unknown keywords stay on the node.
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

pub(super) fn explicit_types(schema: &str) -> Option<String> {
    rewrite_value(schema, true)
}

fn rewrite_value(raw: &str, infer: bool) -> Option<String> {
    match raw.trim_start().as_bytes().first() {
        Some(b'{') => rewrite_schema(raw, infer),
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
            let rewritten: Vec<Option<String>> = items
                .iter()
                .map(|item| rewrite_value(item.get(), infer))
                .collect();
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

fn rewrite_schema(raw: &str, infer: bool) -> Option<String> {
    let Entries(entries) = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    let mut fields = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let rewritten = match holds(&key) {
            Holds::Data => None,
            Holds::Schema => rewrite_value(value.get(), true),
            Holds::Schemas => rewrite_members(value.get()),
            Holds::Refinements => rewrite_value(value.get(), false),
        };
        changed |= rewritten.is_some();
        fields.push((key, rewritten.unwrap_or_else(|| value.get().to_owned())));
    }
    match type_node(&fields, infer) {
        Some(typed) => Some(typed),
        None if changed => render(&fields),
        None => None,
    }
}

fn rewrite_members(raw: &str) -> Option<String> {
    let Entries(entries) = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    let mut fields = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let rewritten = rewrite_value(value.get(), true);
        changed |= rewritten.is_some();
        fields.push((key, rewritten.unwrap_or_else(|| value.get().to_owned())));
    }
    if changed { render(&fields) } else { None }
}

fn type_node(fields: &[(String, String)], infer: bool) -> Option<String> {
    let Some((_, declared)) = fields.iter().find(|(key, _)| key == "type") else {
        return if infer {
            retype(fields, &implied_types(fields))
        } else {
            None
        };
    };
    match serde_json::from_str::<String>(declared) {
        Ok(single) if lacks_items(fields, &single) => {
            let mut node = fields.to_vec();
            add_items(&mut node, &single);
            render(&node)
        }
        Ok(_) => None,
        Err(_) => {
            let declared: Vec<String> = serde_json::from_str(declared).ok()?;
            let mut types = Vec::with_capacity(declared.len());
            for ty in declared {
                push_unique(&mut types, ty);
            }
            retype(fields, &types)
        }
    }
}

fn implied_types(fields: &[(String, String)]) -> Vec<String> {
    let mut types = Vec::new();
    if let Some((_, values)) = fields.iter().find(|(key, _)| key == "enum") {
        let Ok(values) = serde_json::from_str::<Vec<&RawValue>>(values) else {
            return types;
        };
        for value in values {
            push_unique(&mut types, value_type(value.get()).to_owned());
        }
        if types.iter().any(|ty| ty == "number") {
            types.retain(|ty| ty != "integer");
        }
        return types;
    }
    for (key, _) in fields {
        if let Placement::Only(kind) = placement(key) {
            push_unique(&mut types, kind.name().to_owned());
        }
    }
    types
}

fn value_type(raw: &str) -> &'static str {
    match raw.as_bytes().first() {
        Some(b'"') => "string",
        Some(b'{') => "object",
        Some(b'[') => "array",
        Some(b't' | b'f') => "boolean",
        Some(b'n') => "null",
        _ if raw.contains(['.', 'e', 'E']) => "number",
        _ => "integer",
    }
}

fn push_unique(types: &mut Vec<String>, ty: String) {
    if !types.contains(&ty) {
        types.push(ty);
    }
}

fn lacks_items(fields: &[(String, String)], ty: &str) -> bool {
    ty == "array" && !fields.iter().any(|(key, _)| key == "items")
}

fn add_items(node: &mut Vec<(String, String)>, ty: &str) {
    if lacks_items(node, ty) {
        node.push(("items".to_owned(), "{}".to_owned()));
    }
}

fn replace_type(
    fields: &[(String, String)],
    with: &(String, String),
    keep: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    let mut node = Vec::with_capacity(fields.len() + 1);
    if !fields.iter().any(|(key, _)| key == "type") {
        node.push(with.clone());
    }
    for (key, value) in fields {
        if key == "type" {
            node.push(with.clone());
        } else if keep(key) {
            node.push((key.clone(), value.clone()));
        }
    }
    node
}

fn retype(fields: &[(String, String)], types: &[String]) -> Option<String> {
    match types {
        [] => None,
        [single] => {
            let ty = ("type".to_owned(), serde_json::to_string(single).ok()?);
            let mut node = replace_type(fields, &ty, |_| true);
            add_items(&mut node, single);
            render(&node)
        }
        several => {
            let mut branches = Vec::with_capacity(several.len());
            for ty in several {
                let mut branch = vec![("type".to_owned(), serde_json::to_string(ty).ok()?)];
                branch.extend(fields.iter().filter(|(key, _)| applies(key, ty)).cloned());
                add_items(&mut branch, ty);
                branches.push(render(&branch)?);
            }
            let any_of = ("anyOf".to_owned(), format!("[{}]", branches.join(",")));
            render(&replace_type(fields, &any_of, |key| {
                matches!(placement(key), Placement::Node)
            }))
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

    fn fit(schema: &str) -> Option<String> {
        explicit_types(schema)
    }

    #[test]
    fn leaves_explicitly_typed_schemas_alone() {
        let schema = r#"{"type": "object", "properties": {"a": {"type": "string", "enum": ["x"]}}, "required": ["a"]}"#;
        assert_eq!(fit(schema), None);
        for untyped in [
            "{}",
            r#"{"description":"anything"}"#,
            r#"{"const":"x"}"#,
            r##"{"$ref":"#/$defs/a"}"##,
            r#"{"anyOf":[{"type":"string"}],"description":"d"}"#,
            "true",
        ] {
            assert_eq!(fit(untyped), None, "{untyped}");
        }
    }

    #[test]
    fn collapses_a_single_type_in_place() {
        assert_eq!(
            fit(r#"{"description":"d","type":["string"],"minLength":1}"#).as_deref(),
            Some(r#"{"description":"d","type":"string","minLength":1}"#)
        );
    }

    #[test]
    fn splits_a_nullable_scalar_and_keeps_annotations_on_the_node() {
        assert_eq!(
            fit(r#"{"description":"Due date","type":["string","null"],"format":"date","enum":["2026-01-01",null],"default":null}"#).as_deref(),
            Some(r#"{"description":"Due date","anyOf":[{"type":"string","format":"date","enum":["2026-01-01",null]},{"type":"null","enum":["2026-01-01",null]}],"default":null}"#)
        );
    }

    #[test]
    fn moves_type_specific_keywords_into_their_branch() {
        assert_eq!(
            fit(r#"{"type":["array","object","integer","null"],"items":{"type":"string"},"properties":{"a":{"type":"integer"}},"required":["a"],"minimum":1.50,"x-order":3}"#).as_deref(),
            Some(r#"{"anyOf":[{"type":"array","items":{"type":"string"}},{"type":"object","properties":{"a":{"type":"integer"}},"required":["a"]},{"type":"integer","minimum":1.50},{"type":"null"}],"x-order":3}"#)
        );
    }

    #[test]
    fn dedupes_repeated_types_in_order() {
        assert_eq!(
            fit(r#"{"type":["null","string","null"]}"#).as_deref(),
            Some(r#"{"anyOf":[{"type":"null"},{"type":"string"}]}"#)
        );
    }

    #[test]
    fn infers_the_type_of_an_enum_from_its_values() {
        for (schema, fitted) in [
            (
                r#"{"description":"Chart form.","enum":["line","bars"]}"#,
                r#"{"type":"string","description":"Chart form.","enum":["line","bars"]}"#,
            ),
            (r#"{"enum":[5,10]}"#, r#"{"type":"integer","enum":[5,10]}"#),
            (r#"{"enum":[1,2.5]}"#, r#"{"type":"number","enum":[1,2.5]}"#),
            (r#"{"enum":[2e3,1]}"#, r#"{"type":"number","enum":[2e3,1]}"#),
            (r#"{"enum":[true]}"#, r#"{"type":"boolean","enum":[true]}"#),
            (
                r#"{"enum":["a",null]}"#,
                r#"{"anyOf":[{"type":"string","enum":["a",null]},{"type":"null","enum":["a",null]}]}"#,
            ),
        ] {
            assert_eq!(fit(schema).as_deref(), Some(fitted), "{schema}");
        }
    }

    #[test]
    fn infers_the_type_from_type_specific_keywords() {
        for (schema, fitted) in [
            (
                r#"{"properties":{"from":{"type":"string"}},"required":["from"]}"#,
                r#"{"type":"object","properties":{"from":{"type":"string"}},"required":["from"]}"#,
            ),
            (
                r#"{"items":{"type":"string"}}"#,
                r#"{"type":"array","items":{"type":"string"}}"#,
            ),
            (
                r#"{"minItems":1}"#,
                r#"{"type":"array","minItems":1,"items":{}}"#,
            ),
            (
                r#"{"description":"d","minLength":1,"minimum":0}"#,
                r#"{"anyOf":[{"type":"string","minLength":1},{"type":"number","minimum":0}],"description":"d"}"#,
            ),
        ] {
            assert_eq!(fit(schema).as_deref(), Some(fitted), "{schema}");
        }
    }

    #[test]
    fn gives_arrays_without_items_an_open_items_schema() {
        for (schema, fitted) in [
            (
                r#"{"type":"array","maxItems":3}"#,
                r#"{"type":"array","maxItems":3,"items":{}}"#,
            ),
            (
                r#"{"type":"array","prefixItems":[{"type":"string"},{}]}"#,
                r#"{"type":"array","prefixItems":[{"type":"string"},{}],"items":{}}"#,
            ),
            (
                r#"{"type":["array","null"]}"#,
                r#"{"anyOf":[{"type":"array","items":{}},{"type":"null"}]}"#,
            ),
        ] {
            assert_eq!(fit(schema).as_deref(), Some(fitted), "{schema}");
        }
        assert_eq!(fit(r#"{"type":"array","items":[{"type":"string"}]}"#), None);
    }

    #[test]
    fn rewrites_nested_schemas_but_not_data() {
        let schema = r#"{"type":"object","properties":{"default":{"type":["string","null"]},"tags":{"type":"array","items":[{"type":["integer"]}]}},"$defs":{"enum":{"type":["boolean","null"]}},"default":{"type":["kept","as","data"]},"examples":[{"type":["x","y"]}],"x-meta":{"type":["a","b"],"required":true}}"#;
        assert_eq!(
            fit(schema).as_deref(),
            Some(
                r#"{"type":"object","properties":{"default":{"anyOf":[{"type":"string"},{"type":"null"}]},"tags":{"type":"array","items":[{"type":"integer"}]}},"$defs":{"enum":{"anyOf":[{"type":"boolean"},{"type":"null"}]}},"default":{"type":["kept","as","data"]},"examples":[{"type":["x","y"]}],"x-meta":{"type":["a","b"],"required":true}}"#
            )
        );
    }

    #[test]
    fn leaves_refinements_to_the_parent_type() {
        let schema = r#"{"type":"string","allOf":[{"pattern":"^a"},{"maxLength":3}],"not":{"enum":["ab"]},"if":{"minLength":2},"then":{"pattern":"b$"}}"#;
        assert_eq!(fit(schema), None);
        assert_eq!(
            fit(r#"{"type":"string","allOf":[{"type":["string"],"pattern":"^a"}]}"#).as_deref(),
            Some(r#"{"type":"string","allOf":[{"type":"string","pattern":"^a"}]}"#)
        );
    }

    #[test]
    fn rewrites_inside_moved_keywords_first() {
        assert_eq!(
            fit(r#"{"type":["array","null"],"items":{"type":["string","null"]}}"#).as_deref(),
            Some(
                r#"{"anyOf":[{"type":"array","items":{"anyOf":[{"type":"string"},{"type":"null"}]}},{"type":"null"}]}"#
            )
        );
        assert_eq!(
            fit(r#"{"type":"array","items":{"enum":["a"]}}"#).as_deref(),
            Some(r#"{"type":"array","items":{"type":"string","enum":["a"]}}"#)
        );
    }

    #[test]
    fn leaves_types_it_cannot_read() {
        assert_eq!(fit(r#"{"type":[]}"#), None);
        assert_eq!(fit(r#"{"type":["string",1]}"#), None);
        assert_eq!(fit(r#"{"enum":"not a list"}"#), None);
        assert_eq!(fit("not json"), None);
    }

    #[test]
    fn is_deterministic() {
        let schema = r#"{"type":"object","properties":{"due":{"type":["string","null"],"format":"date"},"form":{"enum":["a"]}}}"#;
        assert_eq!(fit(schema), fit(schema));
    }
}
