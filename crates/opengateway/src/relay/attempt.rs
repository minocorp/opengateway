use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response, header};
use futures_util::Stream;
use proto::error::{ErrorBody, ErrorKind};
use proto::translate::{self, Collector, To};
use proto::{Api, sealed};
use serde_json::Value;
use tokio::time::timeout;

use super::alive::event_stream;
use super::frames::{Cut, Frames, Meaning, meaning, parse};
use super::{Ask, Asker, Relay, json_response};
use crate::book::{Account, Answer, Book, Event, Failure, Left};
use crate::decide::{Call, Kind, Trouble};
use crate::vendor::{self, Vendors, Verdict};

const A_WHOLE_ANSWER: Duration = Duration::from_secs(600);
const VENDOR_WORDS: usize = 300;

pub(super) enum Outcome {
    Answered(Response<Body>),
    Failed(Failed),
    CannotRead(String),
    Stopping,
}

pub(super) struct Failed {
    pub(super) verdict: Verdict,
    pub(super) model: String,
    pub(super) sent_at: i64,
    pub(super) status: u16,
    pub(super) words: String,
    pub(super) response: Option<Response<Body>>,
}

pub(super) struct Sending<'a> {
    pub(super) account: &'a Arc<Account>,
    pub(super) translated: bool,
    pub(super) model: String,
    pub(super) sealed_from: usize,
    pub(super) silence: Duration,
    pub(super) left: Option<Left>,
}

pub(super) fn words_of(body: &[u8]) -> String {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    [
        "/error/message",
        "/detail",
        "/message",
        "/base_resp/status_msg",
    ]
    .iter()
    .find_map(|pointer| parsed.pointer(pointer)?.as_str().map(str::to_owned))
    .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned())
    .chars()
    .take(VENDOR_WORDS)
    .collect()
}

// What is still to be written down once the end of an answer is known.
struct Pending {
    book: Arc<Book>,
    asker: Asker,
    account: Arc<Account>,
    model: String,
    sent_at: i64,
    left: Option<Left>,
}

impl Pending {
    fn call(&self) -> Call<'_> {
        Call {
            account: self.account.id,
            model: &self.model,
            sent_at: self.sent_at,
        }
    }

    fn whole(self) {
        let now = crate::now();
        let answer = Answer {
            at: now,
            computer: self.asker.computer.clone(),
            program: self.asker.program.clone(),
            conversation: self.asker.agent.clone(),
            asked: self.asker.model.clone(),
            answered: (self.model != self.asker.model).then(|| self.model.clone()),
            account: self.account.label(),
            ms: now - self.asker.asked_at,
            left: self.left.clone(),
        };
        self.book.answered(&self.call(), answer);
    }

    fn broke_off(self, cut: Cut) {
        let Cut::Vendor(verdict) = cut else {
            return;
        };
        let trouble = match verdict {
            Verdict::Out(trouble) => trouble,
            Verdict::SignInRefused => Trouble::SignIn,
            Verdict::Sealed | Verdict::Invalid => Trouble::Outage,
        };
        self.book.failed(&self.call(), trouble, None);
        self.book.happened(Event::BrokeOff(Failure {
            computer: self.asker.computer.clone(),
            program: self.asker.program.clone(),
            model: self.model.clone(),
            account: self.account.label(),
            status: 200,
            words: String::new(),
            conversation: self.asker.agent.clone(),
        }));
    }
}

struct Reading {
    frames: Frames,
    kind: Kind,
    client: Api,
    translation: Option<translate::Stream>,
}

impl Reading {
    // The bytes for the client, and what the vendor's event meant.
    fn shape(&mut self, raw: Bytes) -> (Vec<Bytes>, Meaning) {
        let Some(frame) = parse(&raw) else {
            let bytes = if self.translation.is_some() {
                Vec::new()
            } else {
                vec![raw]
            };
            return (bytes, Meaning::Bookkeeping);
        };
        let meaning = meaning(self.kind, &frame);
        let Some(translation) = &mut self.translation else {
            return (vec![raw], meaning);
        };
        if matches!(meaning, Meaning::Failure(_)) {
            return (Vec::new(), meaning);
        }
        match translation.push(&frame) {
            Ok(mut bytes) => {
                if meaning == Meaning::End {
                    bytes.extend(translation.finish());
                }
                (bytes, meaning)
            }
            Err(_) => (Vec::new(), Meaning::Failure(Verdict::Out(Trouble::Outage))),
        }
    }

    fn broken_off(&mut self) -> Vec<Bytes> {
        let error = ErrorBody::new(502, ErrorKind::Server, "The answer broke off.");
        match &mut self.translation {
            Some(translation) => translation.fail(&error),
            None => vec![error.sse(self.client)],
        }
    }

    // Until the first real content nothing reaches the client, so any trouble stays unseen.
    async fn begin(&mut self) -> Result<(VecDeque<Bytes>, bool), Cut> {
        let mut held = VecDeque::new();
        loop {
            let raw = self.frames.next().await?.ok_or(Trouble::Outage)?;
            let (bytes, meaning) = self.shape(raw);
            held.extend(bytes);
            match meaning {
                Meaning::Bookkeeping => {}
                Meaning::Content => return Ok((held, false)),
                Meaning::End => return Ok((held, true)),
                Meaning::Failure(verdict) => return Err(Cut::Vendor(verdict)),
            }
        }
    }

    fn stream(
        self,
        held: VecDeque<Bytes>,
        is_whole: bool,
        pending: Pending,
    ) -> impl Stream<Item = Result<Bytes, std::convert::Infallible>> {
        let mut pending = Some(pending);
        if is_whole && let Some(pending) = pending.take() {
            pending.whole();
        }
        futures_util::stream::unfold(
            (self, held, pending),
            |(mut reading, mut held, mut pending)| async move {
                loop {
                    if let Some(bytes) = held.pop_front() {
                        return Some((Ok(bytes), (reading, held, pending)));
                    }
                    let settled = pending.take()?;
                    let cut = match reading.frames.next().await {
                        Ok(Some(raw)) => {
                            let (bytes, meaning) = reading.shape(raw);
                            held.extend(bytes);
                            match meaning {
                                Meaning::Bookkeeping | Meaning::Content => {
                                    pending = Some(settled);
                                    continue;
                                }
                                Meaning::End => {
                                    settled.whole();
                                    continue;
                                }
                                Meaning::Failure(verdict) => {
                                    if reading.translation.is_some() {
                                        held.extend(reading.broken_off());
                                    }
                                    settled.broke_off(Cut::Vendor(verdict));
                                    continue;
                                }
                            }
                        }
                        Ok(None) => Trouble::Outage.into(),
                        Err(cut) => cut,
                    };
                    held.extend(reading.broken_off());
                    settled.broke_off(cut);
                }
            },
        )
    }
}

async fn collected(mut frames: Frames, kind: Kind, back: translate::Back) -> Result<Bytes, Cut> {
    let mut collector = Collector::new(back);
    loop {
        let raw = frames.next().await?.ok_or(Trouble::Outage)?;
        let Some(frame) = parse(&raw) else {
            continue;
        };
        let meaning = meaning(kind, &frame);
        if let Meaning::Failure(verdict) = meaning {
            return Err(Cut::Vendor(verdict));
        }
        collector.push(&frame).map_err(|_| Trouble::Outage)?;
        if meaning == Meaning::End {
            return collector.finish().map_err(|_| Trouble::Outage.into());
        }
    }
}

struct Outgoing {
    headers: HeaderMap,
    body: Bytes,
    url: String,
    back: Option<translate::Back>,
    notes: String,
}

fn outgoing(vendors: &Vendors, ask: &Ask, sending: &Sending<'_>) -> Result<Outgoing, String> {
    let account = sending.account;
    let unsealed = sealed::without(ask.api, &ask.body, sending.sealed_from).map(Bytes::from);
    let body = unsealed.unwrap_or_else(|| ask.body.clone());
    if !sending.translated {
        return Ok(Outgoing {
            headers: vendor::relayed_headers(account, &ask.headers),
            body,
            url: format!("{}{}", vendors.url(account), ask.query),
            back: None,
            notes: String::new(),
        });
    }
    let conversation = ask.conversation.as_deref();
    let to = To {
        vendor: match account.kind {
            Kind::ChatGptPlan => translate::Vendor::ChatGpt,
            Kind::OpenAiKey => translate::Vendor::Responses,
            Kind::ClaudePlan | Kind::AnthropicKey | Kind::OtherPlan | Kind::OtherKey => {
                translate::Vendor::Messages
            }
        },
        model: &sending.model,
        conversation,
    };
    let made = translate::request(ask.api, &to, &body).map_err(|error| error.to_string())?;
    let notes: Vec<String> = made.notes.iter().map(ToString::to_string).collect();
    Ok(Outgoing {
        headers: vendor::own_headers(account, conversation),
        body: made.body,
        url: vendors.url(account),
        back: Some(made.back),
        notes: notes.join("; "),
    })
}

fn relayed_words(
    ask: &Ask,
    translated: bool,
    status: u16,
    headers: &HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if translated {
        let words = words_of(&body);
        // Claude Code shortens the conversation by itself when the message opens like this.
        // https://platform.claude.com/docs/en/api/errors
        let words = if vendor::is_about_length(&body) {
            format!("prompt is too long: {words}")
        } else {
            words
        };
        let error = ErrorBody::new(status, ErrorKind::InvalidRequest, words);
        return json_response(status, error.json(ask.api));
    }
    let mut response = json_response(status, body);
    for name in ["request-id", "x-request-id", "x-should-retry"] {
        if let Some(value) = headers.get(name) {
            response.headers_mut().insert(name, value.clone());
        }
    }
    response
}

pub(super) async fn attempt(relay: &Relay, ask: &Ask, sending: Sending<'_>) -> Outcome {
    let outgoing = match outgoing(&relay.vendors, ask, &sending) {
        Ok(outgoing) => outgoing,
        Err(reason) => return Outcome::CannotRead(reason),
    };
    let Sending {
        account,
        translated,
        model,
        sealed_from,
        silence,
        left,
    } = sending;
    let kind = account.kind;
    let sent_at = crate::now();
    let failed = |cut: Cut, model: String| match cut {
        Cut::Stopping => Outcome::Stopping,
        Cut::Vendor(verdict) => Outcome::Failed(Failed {
            verdict,
            model,
            sent_at,
            status: 0,
            words: String::new(),
            response: None,
        }),
    };
    // An answer that is not streamed says nothing until it is whole.
    let silence = if ask.stream { silence } else { A_WHOLE_ANSWER };
    let request = relay
        .vendors
        .http
        .post(outgoing.url)
        .headers(outgoing.headers)
        .body(outgoing.body);
    let response = match timeout(silence, request.send()).await {
        Err(_) => return failed(Trouble::Silent.into(), model),
        Ok(Err(_)) => return failed(Trouble::Outage.into(), model),
        Ok(Ok(response)) => response,
    };
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    if let Some(shares) = vendor::shares(kind, &headers, crate::now()) {
        relay.book.saw(account.id, shares);
    }
    if !(200..300).contains(&status) {
        let body = timeout(silence, response.bytes())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
        return Outcome::Failed(Failed {
            verdict: vendor::refusal(kind, status, &headers, &parsed, crate::now()),
            model,
            sent_at,
            status,
            words: words_of(&body),
            response: Some(relayed_words(ask, translated, status, &headers, body)),
        });
    }

    let is_stream = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let pending = Pending {
        book: Arc::clone(&relay.book),
        asker: ask.asker.clone(),
        account: Arc::clone(account),
        model: model.clone(),
        sent_at,
        left,
    };
    let belongs = || {
        relay.book.belongs(&ask.asked(), account.id, sealed_from);
    };
    let mut answer = if is_stream && ask.stream {
        let mut reading = Reading {
            frames: Frames::new(response, silence, relay.stopping.clone()),
            kind,
            client: ask.api,
            translation: outgoing.back.map(translate::Stream::new),
        };
        let (held, is_whole) = match reading.begin().await {
            Ok(begun) => begun,
            Err(cut) => return failed(cut, model),
        };
        belongs();
        event_stream(Body::from_stream(reading.stream(held, is_whole, pending)))
    } else {
        let whole = match (is_stream, outgoing.back) {
            (true, Some(back)) => {
                let frames = Frames::new(response, silence, relay.stopping.clone());
                collected(frames, kind, back).await
            }
            (_, back) => match (timeout(silence, response.bytes()).await, back) {
                (Ok(Ok(body)), Some(back)) => {
                    translate::answer(&back, &body).map_err(|_| Trouble::Outage.into())
                }
                (Ok(Ok(body)), None) => Ok(body),
                (Ok(Err(_)), _) => Err(Trouble::Outage.into()),
                (Err(_), _) => Err(Trouble::Silent.into()),
            },
        };
        let body = match whole {
            Ok(body) => body,
            Err(cut) => return failed(cut, model),
        };
        belongs();
        pending.whole();
        json_response(200, body)
    };
    if translated {
        if let Ok(notes) = HeaderValue::from_str(&outgoing.notes)
            && !notes.is_empty()
        {
            answer.headers_mut().insert("x-opengateway-note", notes);
        }
    } else {
        for (name, value) in &vendor::answer_headers(&headers) {
            answer.headers_mut().insert(name, value.clone());
        }
    }
    Outcome::Answered(answer)
}
