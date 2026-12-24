// Codex groups tools in namespaces, and with some models sends them inside the input. The Messages
// API has neither, so they become plain tools named `<namespace>__<name>` and calls are named back.
use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default)]
pub(crate) struct Names(BTreeMap<String, (String, String)>);

impl Names {
    fn join(&mut self, space: &str, name: &str) -> String {
        // Codex's default namespace; its tools are known by their bare names.
        let joined = if space == "functions" {
            name.to_owned()
        } else {
            format!("{space}__{name}")
        };
        self.0
            .insert(joined.clone(), (space.to_owned(), name.to_owned()));
        joined
    }

    fn tools(&mut self, tools: &[Value], out: &mut Vec<Value>) {
        for tool in tools {
            let space = tool.get("name").and_then(Value::as_str);
            let inner = tool.get("tools").and_then(Value::as_array);
            match (tool.get("type").and_then(Value::as_str), space, inner) {
                (Some("namespace"), Some(space), Some(inner)) => {
                    for tool in inner {
                        let mut tool = tool.clone();
                        if let Some(Value::String(name)) = tool.get_mut("name") {
                            *name = self.join(space, name);
                        }
                        out.push(tool);
                    }
                }
                _ => out.push(tool.clone()),
            }
        }
    }

    // A Responses request as the Messages translation can read it.
    pub(crate) fn flatten(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let mut body: Map<String, Value> = serde_json::from_slice(body).ok()?;
        let mut tools = Vec::new();
        if let Some(Value::Array(listed)) = body.get("tools") {
            self.tools(listed, &mut tools);
        }
        if let Some(Value::Array(input)) = body.get_mut("input") {
            input.retain(|item| {
                let extra = item.get("type").and_then(Value::as_str) == Some("additional_tools");
                if let (true, Some(Value::Array(listed))) = (extra, item.get("tools")) {
                    self.tools(listed, &mut tools);
                }
                !extra
            });
            for item in input {
                if let Value::Object(item) = item {
                    if let (Some(Value::String(space)), Some(Value::String(name))) =
                        (item.remove("namespace"), item.get("name").cloned())
                    {
                        let joined = self.join(&space, &name);
                        item.insert("name".to_owned(), joined.into());
                    }
                    for key in ["content", "output"] {
                        if let Some(Value::Array(parts)) = item.get_mut(key) {
                            for part in parts {
                                if part.get("type").and_then(Value::as_str) == Some("input_image")
                                    && let Value::Object(part) = part
                                {
                                    part.remove("detail");
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(Value::Object(reasoning)) = body.get_mut("reasoning") {
            reasoning.remove("context");
        }
        if !tools.is_empty() {
            body.insert("tools".to_owned(), tools.into());
        }
        serde_json::to_vec(&body).ok()
    }

    fn name_back(&self, value: &mut Value) {
        match value {
            Value::Object(map) => {
                let call = matches!(
                    map.get("type").and_then(Value::as_str),
                    Some("function_call" | "custom_tool_call")
                );
                if call
                    && let Some((space, name)) = map
                        .get("name")
                        .and_then(Value::as_str)
                        .and_then(|joined| self.0.get(joined))
                {
                    map.insert("name".to_owned(), name.clone().into());
                    map.insert("namespace".to_owned(), space.clone().into());
                }
                for value in map.values_mut() {
                    self.name_back(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    self.name_back(value);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    pub(crate) fn restore(&self, answer: Bytes) -> Bytes {
        if self.0.is_empty() {
            return answer;
        }
        let Ok(mut value) = serde_json::from_slice(&answer) else {
            return answer;
        };
        self.name_back(&mut value);
        serde_json::to_vec(&value).map_or(answer, Bytes::from)
    }

    // One SSE frame as an encoder of `proto` writes it.
    pub(crate) fn restore_frame(&self, frame: Bytes) -> Bytes {
        if self.0.is_empty() {
            return frame;
        }
        let Ok(text) = std::str::from_utf8(&frame) else {
            return frame;
        };
        let Some((head, data)) = text.split_once("data: ") else {
            return frame;
        };
        let data = self.restore(Bytes::copy_from_slice(data.trim_end().as_bytes()));
        let mut out = head.as_bytes().to_vec();
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(&data);
        out.extend_from_slice(b"\n\n");
        out.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_namespaced_tool_goes_flat_and_its_call_comes_back() {
        let mut names = Names::default();
        let body = br#"{"input":[{"type":"additional_tools","tools":[{"type":"namespace","name":"mcp__lab","tools":[{"type":"function","name":"add"}]}]},{"type":"function_call","name":"add","namespace":"mcp__lab"}]}"#;
        let flat = names.flatten(body).unwrap();
        let flat: Value = serde_json::from_slice(&flat).unwrap();
        assert_eq!(flat["tools"][0]["name"], "mcp__lab__add");
        assert_eq!(flat["input"][0]["name"], "mcp__lab__add");
        let back = names.restore_frame(Bytes::from_static(
            b"event: x\ndata: {\"item\":{\"type\":\"function_call\",\"name\":\"mcp__lab__add\"}}\n\n",
        ));
        let back = String::from_utf8_lossy(&back);
        assert!(back.contains(r#""namespace":"mcp__lab""#), "{back}");
    }
}
