use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::Api;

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

fn history(api: Api, body: &[u8]) -> Option<&RawValue> {
    let body: Body<'_> = serde_json::from_slice(body).ok()?;
    match api {
        Api::Messages => body.messages,
        Api::Responses => body.input,
    }
}

fn list(text: &str) -> Vec<&RawValue> {
    serde_json::from_str(text).unwrap_or_default()
}

fn is_reasoning(api: Api, raw: &RawValue) -> bool {
    serde_json::from_str::<Head<'_>>(raw.get()).is_ok_and(|head| {
        let kind = head.kind.as_deref();
        match api {
            Api::Messages => matches!(kind, Some("thinking" | "redacted_thinking")),
            Api::Responses => kind == Some("reasoning"),
        }
    })
}

pub fn len(api: Api, body: &[u8]) -> usize {
    history(api, body).map_or(0, |raw| list(raw.get()).len())
}

// Leaves out the reasoning written before item `from`; every other byte stays as it was. A
// compaction item stays: it is all that is left of the conversation it stands for.
pub fn without(api: Api, body: &[u8], from: usize) -> Option<Vec<u8>> {
    if from == 0 {
        return None;
    }
    let history = history(api, body)?;
    let rewritten = rewrite(history, |at, item| match api {
        _ if at >= from => Kept::Same,
        Api::Responses if is_reasoning(api, item) => Kept::Not,
        Api::Responses => Kept::Same,
        Api::Messages => without_thinking(item),
    })?;
    let start = offset(body, history.get())?;
    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(body.get(..start)?);
    out.extend_from_slice(rewritten.as_bytes());
    out.extend_from_slice(body.get(start + history.get().len()..)?);
    Some(out)
}

enum Kept {
    Same,
    Changed(String),
    Not,
}

fn without_thinking(message: &RawValue) -> Kept {
    let Ok(Message {
        content: Some(content),
    }) = serde_json::from_str(message.get())
    else {
        return Kept::Same;
    };
    let Some(rewritten) = rewrite(content, |_, block| {
        if is_reasoning(Api::Messages, block) {
            Kept::Not
        } else {
            Kept::Same
        }
    }) else {
        return Kept::Same;
    };
    // A message may not be empty, while neighbours of one role are read as one turn.
    // https://platform.claude.com/docs/en/api/messages
    if list(&rewritten).is_empty() {
        return Kept::Not;
    }
    let text = message.get();
    offset(text.as_bytes(), content.get())
        .and_then(|start| {
            let (head, tail) = (text.get(..start)?, text.get(start + content.get().len()..)?);
            Some(Kept::Changed(format!("{head}{rewritten}{tail}")))
        })
        .unwrap_or(Kept::Same)
}

// Where a value borrowed from `outer` begins in it.
fn offset(outer: &[u8], inner: &str) -> Option<usize> {
    (inner.as_ptr() as usize).checked_sub(outer.as_ptr() as usize)
}

// One array with some elements changed or left out, the separators of the others as they were.
// `None` when nothing changes.
fn rewrite(array: &RawValue, mut keep: impl FnMut(usize, &RawValue) -> Kept) -> Option<String> {
    let text = array.get();
    let mut out = String::new();
    let mut changed = false;
    let mut written = false;
    let mut first = None;
    let mut end = 0;
    for (at, item) in list(text).into_iter().enumerate() {
        let start = offset(text.as_bytes(), item.get())?;
        first.get_or_insert(start);
        let kept = keep(at, item);
        changed |= !matches!(kept, Kept::Same);
        let value = match &kept {
            Kept::Same => Some(item.get()),
            Kept::Changed(value) => Some(value.as_str()),
            Kept::Not => None,
        };
        if let Some(value) = value {
            if written {
                out.push_str(text.get(end..start)?);
            }
            out.push_str(value);
            written = true;
        }
        end = start + item.get().len();
    }
    if !changed {
        return None;
    }
    Some(format!("{}{out}{}", text.get(..first?)?, text.get(end..)?))
}
