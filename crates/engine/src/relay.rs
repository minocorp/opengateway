use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt as _};
use proto::error::{ErrorBody, ErrorKind};
use proto::ir::Event;
use proto::{Api, sse};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::decide::Trouble;
use crate::translate;
use crate::vendor::{self, Verdict};

type Chunks = Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>;

const BROKEN: &str = "The answer broke off upstream.";

pub(crate) struct Frames {
    chunks: Chunks,
    buffer: BytesMut,
    scanned: usize,
    silence: Duration,
}

impl Frames {
    pub(crate) fn new(response: reqwest::Response, silence: Duration) -> Self {
        Self {
            chunks: Box::pin(response.bytes_stream()),
            buffer: BytesMut::new(),
            scanned: 0,
            silence,
        }
    }

    fn split(&mut self) -> Option<Bytes> {
        let from = self.scanned.saturating_sub(3);
        let tail = self.buffer.get(from..).unwrap_or_default();
        let lf = tail.windows(2).position(|w| w == b"\n\n").map(|i| i + 2);
        let crlf = tail
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| i + 4);
        let end = match (lf, crlf) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(end) = end {
            self.scanned = 0;
            Some(self.buffer.split_to(from + end).freeze())
        } else {
            self.scanned = self.buffer.len();
            None
        }
    }

    // One event with its bytes as they came. `Ok(None)` is a clean end.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, Trouble> {
        loop {
            if let Some(frame) = self.split() {
                return Ok(Some(frame));
            }
            match timeout(self.silence, self.chunks.next()).await {
                Err(_) => return Err(Trouble::Hung),
                Ok(None) => return Ok(None),
                Ok(Some(Err(_))) => return Err(Trouble::Outage),
                Ok(Some(Ok(chunk))) => self.buffer.extend_from_slice(&chunk),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sniff {
    Content,
    Done,
    Failed(Verdict),
    Other,
}

#[derive(serde::Deserialize)]
struct Head<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<std::borrow::Cow<'a, str>>,
}

fn sniff(upstream: Api, frame: &sse::Frame) -> Sniff {
    let kind = serde_json::from_str::<Head<'_>>(&frame.data)
        .ok()
        .and_then(|head| head.kind);
    let kind = kind.as_deref().or(frame.event.as_deref()).unwrap_or("");
    let failed = || {
        let data: Value = serde_json::from_str(&frame.data).unwrap_or(Value::Null);
        Sniff::Failed(vendor::stream_error(&data))
    };
    match upstream {
        Api::Messages => match kind {
            "content_block_delta" | "content_block_stop" => Sniff::Content,
            "message_stop" => Sniff::Done,
            "error" => failed(),
            _ => Sniff::Other,
        },
        Api::Responses | Api::Chat => match kind {
            "response.completed" | "response.incomplete" => Sniff::Done,
            "response.failed" | "error" => failed(),
            "response.output_item.done" => Sniff::Content,
            kind if kind
                .rsplit_once('.')
                .is_some_and(|(_, last)| last == "delta") =>
            {
                Sniff::Content
            }
            _ => Sniff::Other,
        },
    }
}

pub(crate) struct Answer {
    pub(crate) frames: Frames,
    pub(crate) client: Api,
    pub(crate) upstream: Api,
    pub(crate) translation: Option<translate::Stream>,
    pub(crate) response_id: String,
}

impl Answer {
    // Returns the bytes for the client and what the vendor's event meant.
    fn shape(&mut self, raw: Bytes) -> (Vec<Bytes>, Sniff) {
        let Some(frame) = sse::Parser::default().push(&raw).pop() else {
            return (
                if self.translation.is_some() {
                    Vec::new()
                } else {
                    vec![raw]
                },
                Sniff::Other,
            );
        };
        let sniffed = sniff(self.upstream, &frame);
        if self.response_id.is_empty()
            && self.client == Api::Responses
            && let Ok(data) = serde_json::from_str::<Value>(&frame.data)
            && let Some(id) = data.pointer("/response/id").and_then(Value::as_str)
        {
            id.clone_into(&mut self.response_id);
        }
        let Some(translation) = &mut self.translation else {
            return (vec![raw], sniffed);
        };
        let mut out = Vec::new();
        if !matches!(sniffed, Sniff::Failed(_)) {
            for event in translation.events(&frame) {
                out.extend(translation.encode(&event));
            }
        }
        if sniffed == Sniff::Done {
            out.extend(translation.finish());
        }
        (out, sniffed)
    }

    fn broke(&mut self) -> Vec<Bytes> {
        if let Some(translation) = &mut self.translation {
            return translation.encode(&Event::Error(ErrorBody::new(
                502,
                ErrorKind::Server,
                BROKEN,
            )));
        }
        let (name, data) = match self.client {
            Api::Messages => (
                "error",
                json!({ "type": "error", "error": { "type": "api_error", "message": BROKEN } }),
            ),
            Api::Responses | Api::Chat => (
                "response.failed",
                json!({ "type": "response.failed", "response": {
                    "id": self.response_id, "object": "response", "status": "failed",
                    "error": { "code": "server_error", "message": BROKEN },
                } }),
            ),
        };
        vec![sse::frame(Some(name), &data.to_string())]
    }

    // Reads until the first real content. Until then nothing has reached the client, so any
    // trouble stays invisible.
    pub(crate) async fn begin(&mut self) -> Result<(VecDeque<Bytes>, bool), Verdict> {
        let mut held = VecDeque::new();
        loop {
            let Some(raw) = self.frames.next().await.map_err(Verdict::Out)? else {
                return Err(Verdict::Out(Trouble::Outage));
            };
            let (bytes, sniffed) = self.shape(raw);
            match sniffed {
                Sniff::Failed(verdict) => return Err(verdict),
                Sniff::Content => {
                    held.extend(bytes);
                    return Ok((held, false));
                }
                Sniff::Done => {
                    held.extend(bytes);
                    return Ok((held, true));
                }
                Sniff::Other => held.extend(bytes),
            }
        }
    }

    pub(crate) fn rest(
        self,
        held: VecDeque<Bytes>,
        whole: bool,
        ended: impl FnOnce(Option<Verdict>) + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, std::convert::Infallible>> {
        let mut ended = Some(ended);
        if whole && let Some(ended) = ended.take() {
            ended(None);
        }
        futures_util::stream::unfold(
            (self, held, ended),
            move |(mut answer, mut pending, mut ended)| async move {
                loop {
                    if let Some(bytes) = pending.pop_front() {
                        return Some((Ok(bytes), (answer, pending, ended)));
                    }
                    ended.as_ref()?;
                    let verdict = match answer.frames.next().await {
                        Ok(Some(raw)) => {
                            let (bytes, sniffed) = answer.shape(raw);
                            pending.extend(bytes);
                            match sniffed {
                                Sniff::Done => None,
                                Sniff::Failed(verdict) => {
                                    if answer.translation.is_some() {
                                        pending.extend(answer.broke());
                                    }
                                    Some(verdict)
                                }
                                Sniff::Content | Sniff::Other => continue,
                            }
                        }
                        Ok(None) => {
                            pending.extend(answer.broke());
                            Some(Verdict::Out(Trouble::Outage))
                        }
                        Err(trouble) => {
                            pending.extend(answer.broke());
                            Some(Verdict::Out(trouble))
                        }
                    };
                    if let Some(ended) = ended.take() {
                        ended(verdict);
                    }
                }
            },
        )
    }

    // For a client that did not ask for a stream while the vendor only streams.
    pub(crate) async fn collect(mut self) -> Result<Bytes, Verdict> {
        let mut collector = proto::collect::Collector::default();
        let Some(translation) = &mut self.translation else {
            return Err(Verdict::Invalid);
        };
        loop {
            let Some(raw) = self.frames.next().await.map_err(Verdict::Out)? else {
                return Err(Verdict::Out(Trouble::Outage));
            };
            let Some(frame) = sse::Parser::default().push(&raw).pop() else {
                continue;
            };
            let sniffed = sniff(self.upstream, &frame);
            if let Sniff::Failed(verdict) = sniffed {
                return Err(verdict);
            }
            for event in translation.events(&frame) {
                collector.push(&event);
            }
            if sniffed == Sniff::Done {
                break;
            }
        }
        let response = collector
            .finish()
            .map_err(|_| Verdict::Out(Trouble::Outage))?;
        Ok(translate::encode_answer(self.client, response))
    }
}
