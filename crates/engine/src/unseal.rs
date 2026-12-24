use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use proto::Api;

#[derive(Deserialize)]
struct Body<'a> {
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

fn list(raw: &RawValue) -> Vec<&RawValue> {
    serde_json::from_str(raw.get()).unwrap_or_default()
}

fn history(api: Api, body: &[u8]) -> Option<&RawValue> {
    let body: Body<'_> = serde_json::from_slice(body).ok()?;
    match api {
        Api::Messages => body.messages,
        Api::Responses => body.input,
        Api::Chat => None,
    }
}

pub(crate) fn len(api: Api, body: &[u8]) -> usize {
    history(api, body).map_or(0, |raw| list(raw).len())
}

fn is_sealed(raw: &RawValue) -> bool {
    serde_json::from_str::<Head<'_>>(raw.get()).is_ok_and(|head| {
        matches!(
            head.kind.as_deref(),
            Some("reasoning" | "thinking" | "redacted_thinking" | "compaction")
        )
    })
}

// The span of a borrowed value inside the body it was parsed from.
fn span(body: &[u8], raw: &RawValue) -> Option<(usize, usize)> {
    let start = (raw.get().as_ptr() as usize).checked_sub(body.as_ptr() as usize)?;
    Some((start, start + raw.get().len()))
}

fn join(items: &[&str]) -> String {
    format!("[{}]", items.join(","))
}

// Leaves out the reasoning written before item `from`; every other byte stays as it was.
pub(crate) fn without_sealed(api: Api, body: &[u8], from: usize) -> Option<Vec<u8>> {
    let items = list(history(api, body)?);
    let mut edits: Vec<((usize, usize), String)> = Vec::new();
    match api {
        Api::Responses => {
            if !items.iter().take(from).any(|item| is_sealed(item)) {
                return None;
            }
            let kept: Vec<&str> = items
                .iter()
                .enumerate()
                .filter(|(at, item)| *at >= from || !is_sealed(item))
                .map(|(_, item)| item.get())
                .collect();
            edits.push((span(body, history(api, body)?)?, join(&kept)));
        }
        Api::Messages => {
            for item in items.iter().take(from) {
                let Ok(Message {
                    content: Some(content),
                }) = serde_json::from_str::<Message<'_>>(item.get())
                else {
                    continue;
                };
                let blocks = list(content);
                if blocks.iter().any(|block| is_sealed(block)) {
                    let kept: Vec<&str> = blocks
                        .iter()
                        .filter(|block| !is_sealed(block))
                        .map(|block| block.get())
                        .collect();
                    edits.push((span(body, content)?, join(&kept)));
                }
            }
        }
        Api::Chat => {}
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(body.len());
    let mut done = 0;
    for ((start, end), text) in edits {
        out.extend_from_slice(body.get(done..start)?);
        out.extend_from_slice(text.as_bytes());
        done = end;
    }
    out.extend_from_slice(body.get(done..)?);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_only_older_reasoning() {
        let body =
            br#"{"model":"m","input":[{"type":"reasoning","a":1},{"type":"message"},{"type":"reasoning","a":2}],"z":1}"#;
        let out = without_sealed(Api::Responses, body, 2).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"model":"m","input":[{"type":"message"},{"type":"reasoning","a":2}],"z":1}"#
        );
        assert!(without_sealed(Api::Responses, body, 0).is_none());
    }

    #[test]
    fn leaves_out_thinking_blocks() {
        let body = br#"{"messages":[{"role":"assistant","content":[{"type":"thinking"},{"type":"text","text":"a"}]},{"role":"user","content":"b"}]}"#;
        let out = without_sealed(Api::Messages, body, 2).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"messages":[{"role":"assistant","content":[{"type":"text","text":"a"}]},{"role":"user","content":"b"}]}"#
        );
    }
}
