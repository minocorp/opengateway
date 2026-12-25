use std::borrow::Cow;
use std::pin::Pin;
use std::time::Duration;

use axum::body::Bytes;
use bytes::BytesMut;
use futures_util::{Stream, StreamExt as _};
use proto::{Api, sse};
use serde_json::Value;
use tokio::time::timeout;

use super::Stopping;
use crate::decide::{Kind, Trouble};
use crate::vendor::{self, Verdict};

type Chunks = Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    Vendor(Verdict),
    // OpenGateway itself is being stopped, which says nothing about the account.
    Stopping,
}

impl From<Trouble> for Cut {
    fn from(trouble: Trouble) -> Self {
        Self::Vendor(Verdict::Out(trouble))
    }
}

// The vendor's events, each with its bytes as they came.
pub(super) struct Frames {
    chunks: Chunks,
    buffer: BytesMut,
    searched: usize,
    silence: Duration,
    stopping: Stopping,
}

impl Frames {
    pub(super) fn new(response: reqwest::Response, silence: Duration, stopping: Stopping) -> Self {
        Self {
            chunks: Box::pin(response.bytes_stream()),
            buffer: BytesMut::new(),
            searched: 0,
            silence,
            stopping,
        }
    }

    fn split(&mut self) -> Option<Bytes> {
        let from = self.searched.saturating_sub(3);
        let unsearched = self.buffer.get(from..).unwrap_or_default();
        let after = |mark: &[u8]| {
            let at = unsearched.windows(mark.len()).position(|w| w == mark)?;
            Some(at + mark.len())
        };
        let end = [after(b"\n\n"), after(b"\r\n\r\n")]
            .into_iter()
            .flatten()
            .min();
        self.searched = if end.is_some() { 0 } else { self.buffer.len() };
        end.map(|end| self.buffer.split_to(from + end).freeze())
    }

    // Some vendors end without the blank line that closes an event.
    fn last_words(&mut self) -> Option<Bytes> {
        let mut rest = self.buffer.split();
        rest.extend_from_slice(b"\n\n");
        let is_whole =
            |frame: sse::Frame| serde_json::from_str::<serde::de::IgnoredAny>(&frame.data).is_ok();
        parse(&rest).is_some_and(is_whole).then(|| rest.freeze())
    }

    pub(super) async fn next(&mut self) -> Result<Option<Bytes>, Cut> {
        loop {
            if let Some(frame) = self.split() {
                return Ok(Some(frame));
            }
            let chunk = tokio::select! {
                chunk = timeout(self.silence, self.chunks.next()) => chunk,
                () = self.stopping.is_over() => return Err(Cut::Stopping),
            };
            match chunk {
                Err(_) => return Err(Trouble::Silent.into()),
                Ok(None) => return Ok(self.last_words()),
                Ok(Some(Err(_))) => return Err(Trouble::Outage.into()),
                Ok(Some(Ok(chunk))) => self.buffer.extend_from_slice(&chunk),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    Bookkeeping,
    Content,
    End,
    Failure(Verdict),
}

#[derive(serde::Deserialize)]
struct Head<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<Cow<'a, str>>,
}

pub(super) fn parse(raw: &[u8]) -> Option<sse::Frame> {
    sse::Parser::default().push(raw).pop()
}

pub(super) fn meaning(kind: Kind, frame: &sse::Frame) -> Meaning {
    let head = serde_json::from_str::<Head<'_>>(&frame.data).ok();
    let name = head
        .as_ref()
        .and_then(|head| head.kind.as_deref())
        .or(frame.event.as_deref())
        .unwrap_or_default();
    let failure = || {
        let data = serde_json::from_str(&frame.data).unwrap_or(Value::Null);
        Meaning::Failure(vendor::stream_refusal(kind, &data, crate::now()))
    };
    match vendor::speaks(kind) {
        Api::Messages => match name {
            "content_block_delta" | "content_block_stop" => Meaning::Content,
            "message_stop" => Meaning::End,
            "error" => failure(),
            _ => Meaning::Bookkeeping,
        },
        Api::Responses => match name {
            "response.completed" | "response.incomplete" => Meaning::End,
            "response.failed" | "error" => failure(),
            "response.output_item.done" => Meaning::Content,
            name if name.starts_with("response.") && name.rsplit('.').next() == Some("delta") => {
                Meaning::Content
            }
            _ => Meaning::Bookkeeping,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(data: &str) -> sse::Frame {
        sse::Frame {
            event: None,
            data: data.to_owned(),
        }
    }

    #[test]
    fn thinking_counts_as_content_and_bookkeeping_does_not() {
        let thinking = r#"{"type":"content_block_delta","delta":{"type":"thinking_delta"}}"#;
        assert_eq!(
            meaning(Kind::ClaudePlan, &frame(thinking)),
            Meaning::Content
        );
        for data in [r#"{"type":"message_start"}"#, r#"{"type":"ping"}"#] {
            assert_eq!(
                meaning(Kind::ClaudePlan, &frame(data)),
                Meaning::Bookkeeping
            );
        }
        let created = r#"{"type":"response.created"}"#;
        assert_eq!(
            meaning(Kind::ChatGptPlan, &frame(created)),
            Meaning::Bookkeeping
        );
    }

    #[test]
    fn an_error_in_the_stream_says_what_is_wrong_with_the_account() {
        let overloaded = r#"{"type":"error","error":{"type":"overloaded_error"}}"#;
        assert_eq!(
            meaning(Kind::ClaudePlan, &frame(overloaded)),
            Meaning::Failure(Verdict::Out(Trouble::Outage))
        );
    }
}
