use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response};
use futures_util::Stream;
use proto::error::{ErrorBody, ErrorKind};
use proto::translate::{self, Collector, To};
use proto::{Api, sealed, sse};
use serde_json::{Map, Value};
use tokio::time::timeout;

use super::alive::{event_stream, is_event_stream};
use super::frames::{Cut, Frames, Meaning, meaning};
use super::{Ask, Asker, Relay, json_response, millis, refusal};
use crate::book::{Account, Answer, Book, Event, Failure, Left};
use crate::decide::{Call, Kind, Trouble};
use crate::vendor::{self, Vendors, Verdict};

const A_WHOLE_ANSWER: Duration = Duration::from_secs(600);

pub(super) enum Outcome {
    Answered(Response<Body>),
    Failed(Failed),
    CannotRead(String),
    Stopping,
}

pub(super) struct Failed {
    pub(super) verdict: Verdict,
    pub(super) sent_at: i64,
    pub(super) said: Option<Said>,
}

// What the vendor said, and the same in the client's form.
pub(super) struct Said {
    pub(super) status: u16,
    pub(super) words: String,
    pub(super) is_about_length: bool,
    pub(super) response: Box<Response<Body>>,
}

impl Said {
    pub(super) fn own(client: Api, words: String) -> Self {
        let error = ErrorBody::new(400, ErrorKind::InvalidRequest, words.as_str());
        Self {
            status: 400,
            is_about_length: false,
            response: Box::new(refusal(client, &error)),
            words,
        }
    }
}

pub(super) struct Sending<'a> {
    pub(super) account: &'a Arc<Account>,
    pub(super) translated: bool,
    pub(super) model: String,
    pub(super) sealed_from: usize,
    // The conversation was with another account until now.
    pub(super) is_new_here: bool,
    pub(super) silence: Duration,
    pub(super) left: Option<Left>,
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
            model: &self.asker.model,
            sent_at: self.sent_at,
        }
    }

    fn whole(self) {
        let answer = Answer {
            at: crate::now(),
            computer: self.asker.computer.clone(),
            program: self.asker.program.clone(),
            conversation: self.asker.agent.clone(),
            asked: self.asker.model.clone(),
            answered: (self.model != self.asker.model).then(|| self.model.clone()),
            account: self.account.label(),
            ms: millis(self.asker.asked.elapsed()),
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
        let Some(frame) = sse::parse(&raw) else {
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
        let error = ErrorBody::broke_off();
        match &mut self.translation {
            Some(translation) => translation.fail(&error),
            None => vec![error.sse(self.client)],
        }
    }

    // Until the first real content nothing reaches the client, so any trouble stays unseen.
    async fn begin(&mut self) -> Result<(VecDeque<Bytes>, bool), (Cut, Option<Said>)> {
        let mut held = VecDeque::new();
        loop {
            let next = self.frames.next().await.map_err(|cut| (cut, None))?;
            let raw = next.ok_or((Trouble::Outage.into(), None))?;
            let (bytes, meaning) = self.shape(raw.clone());
            held.extend(bytes);
            match meaning {
                Meaning::Bookkeeping => {}
                Meaning::Content => return Ok((held, false)),
                Meaning::End => return Ok((held, true)),
                Meaning::Failure(verdict) => {
                    let mut said = said_in_stream(self.client, &raw);
                    if self.translation.is_none() {
                        let whole: Vec<u8> = held.iter().flatten().copied().collect();
                        *said.response = event_stream(Body::from(whole));
                    }
                    return Err((Cut::Vendor(verdict), Some(said)));
                }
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

async fn collected(
    client: Api,
    mut frames: Frames,
    kind: Kind,
    back: translate::Back,
) -> Result<Bytes, (Cut, Option<Said>)> {
    let broken = || (Cut::from(Trouble::Outage), None);
    let mut collector = Collector::new(back);
    loop {
        let next = frames.next().await.map_err(|cut| (cut, None))?;
        let raw = next.ok_or_else(broken)?;
        let Some(frame) = sse::parse(&raw) else {
            continue;
        };
        let meaning = meaning(kind, &frame);
        if let Meaning::Failure(verdict) = meaning {
            return Err((Cut::Vendor(verdict), Some(said_in_stream(client, &raw))));
        }
        collector.push(&frame).map_err(|_| broken())?;
        if meaning == Meaning::End {
            return collector.finish().map_err(|_| broken());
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
        let mut headers = vendor::relayed_headers(account, &ask.headers);
        if sending.is_new_here {
            // It names the server that holds this turn, which is one of the account before.
            // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
            headers.remove("x-codex-turn-state");
        }
        return Ok(Outgoing {
            headers,
            body,
            url: format!("{}{}", vendors.url(account), ask.query),
            back: None,
            notes: String::new(),
        });
    }
    let conversation = ask.conversation.as_deref();
    let to = To {
        vendor: vendor::dialect(account.kind, &sending.model),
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

// The vendor's words about a question that OpenGateway wrote, or about an answer that ended before
// it began.
fn in_the_clients_form(client: Api, status: u16, body: &[u8]) -> Said {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let words: String = vendor::said_in(&parsed)
        .map_or_else(|| String::from_utf8_lossy(body), Into::into)
        .chars()
        .take(vendor::WORDS_KEPT)
        .collect();
    let is_about_length = vendor::is_about_length(body);
    // Claude Code shortens the conversation by itself when the message opens like this.
    // https://platform.claude.com/docs/en/api/errors
    let message = if is_about_length && !words.starts_with(vendor::TOO_LONG) {
        format!("{}: {words}", vendor::TOO_LONG)
    } else if words.is_empty() {
        format!("The vendor refused this question with status {status} and no words.")
    } else {
        words.clone()
    };
    let error = ErrorBody::new(status, ErrorKind::InvalidRequest, message);
    Said {
        status,
        words,
        is_about_length,
        response: Box::new(json_response(status, error.json(client))),
    }
}

fn said_in_stream(client: Api, raw: &Bytes) -> Said {
    let data = sse::parse(raw).map_or_default(|frame| frame.data);
    in_the_clients_form(client, 400, data.as_bytes())
}

fn said(ask: &Ask, translated: bool, status: u16, headers: &HeaderMap, body: Bytes) -> Said {
    let mut said = in_the_clients_form(ask.api, status, &body);
    // What is no JSON was not said by the vendor's API but by something in between.
    let is_the_vendors = serde_json::from_slice::<Map<String, Value>>(&body).is_ok();
    if !translated && is_the_vendors {
        *said.response = json_response(status, body);
        for name in ["request-id", "x-request-id", "x-should-retry"] {
            if let Some(value) = headers.get(name) {
                said.response.headers_mut().insert(name, value.clone());
            }
        }
    }
    said
}

// A proxy or a login page in between also answers with 200.
fn is_an_answer(api: Api, body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Head {
        #[serde(rename = "type")]
        kind: Option<String>,
        object: Option<String>,
    }
    serde_json::from_slice::<Head>(body).is_ok_and(|head| match api {
        Api::Messages => head.kind.as_deref() == Some("message"),
        Api::Responses => head.object.as_deref() == Some("response"),
    })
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
        is_new_here: _,
    } = sending;
    let kind = account.kind;
    let sent_at = crate::now();
    let failed = |cut: Cut, said: Option<Said>| match cut {
        Cut::Stopping => Outcome::Stopping,
        Cut::Vendor(verdict) => Outcome::Failed(Failed {
            verdict,
            sent_at,
            said,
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
        Err(_) => return failed(Trouble::Silent.into(), None),
        Ok(Err(_)) => return failed(Trouble::Outage.into(), None),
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
        let verdict = vendor::refusal(kind, status, &headers, &parsed, crate::now());
        let said = said(ask, translated, status, &headers, body);
        return failed(Cut::Vendor(verdict), Some(said));
    }

    let is_stream = is_event_stream(&headers);
    if ask.stream && !is_stream {
        return failed(Trouble::Outage.into(), None);
    }
    let pending = Pending {
        book: Arc::clone(&relay.book),
        asker: ask.asker.clone(),
        account: Arc::clone(account),
        model,
        sent_at,
        left,
    };
    let belongs = || {
        relay.book.belongs(&ask.asked(), account.id, sealed_from);
    };
    let mut answer = if ask.stream {
        let mut reading = Reading {
            frames: Frames::new(response, silence, relay.stopping.clone()),
            kind,
            client: ask.api,
            translation: outgoing.back.map(translate::Stream::new),
        };
        let (held, is_whole) = match reading.begin().await {
            Ok(begun) => begun,
            Err((cut, said)) => return failed(cut, said),
        };
        belongs();
        event_stream(Body::from_stream(reading.stream(held, is_whole, pending)))
    } else {
        let whole = match (is_stream, outgoing.back) {
            (true, Some(back)) => {
                let frames = Frames::new(response, silence, relay.stopping.clone());
                collected(ask.api, frames, kind, back).await
            }
            (_, back) => match (timeout(silence, response.bytes()).await, back) {
                (Ok(Ok(body)), Some(back)) => {
                    translate::answer(&back, &body).map_err(|_| (Trouble::Outage.into(), None))
                }
                (Ok(Ok(body)), None) if is_an_answer(ask.api, &body) => Ok(body),
                (Ok(Ok(_) | Err(_)), _) => Err((Trouble::Outage.into(), None)),
                (Err(_), _) => Err((Trouble::Silent.into(), None)),
            },
        };
        let body = match whole {
            Ok(body) => body,
            Err((cut, said)) => return failed(cut, said),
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
