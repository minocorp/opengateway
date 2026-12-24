use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes, to_bytes};
use axum::http::{Response, StatusCode, header};
use futures_util::StreamExt as _;
use proto::{Api, sse};
use serde_json::{Value, json};
use tokio::time::timeout;

const EVERY: Duration = Duration::from_secs(10);

type Work = Pin<Box<dyn Future<Output = Response<Body>> + Send>>;

// Claude Code counts ping events. Codex ignores SSE comments but counts an event it does not know.
// Measured against Claude Code 2.1.358 and Codex 0.180.0.
fn sign_of_life(api: Api) -> Bytes {
    let name = match api {
        Api::Messages => "ping",
        Api::Responses | Api::Chat => "keepalive",
    };
    sse::frame(Some(name), &json!({ "type": name }).to_string())
}

fn is_stream(response: &Response<Body>) -> bool {
    response.status() == StatusCode::OK
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"))
}

// The answer came too late to be a status. The client's own error form ends the stream, its retry
// is decided anew and then gets the clean status.
async fn ending(api: Api, response: Response<Body>) -> Bytes {
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let message = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.pointer("/error/message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "No account answered.".to_owned());
    let invalid = status == 400;
    let (name, data) = match api {
        Api::Messages => {
            let kind = if invalid {
                "invalid_request_error"
            } else {
                "api_error"
            };
            let error = json!({ "type": "error", "error": { "type": kind, "message": message } });
            ("error", error)
        }
        Api::Responses | Api::Chat => {
            let code = if invalid {
                "invalid_prompt"
            } else {
                "server_error"
            };
            let failed = json!({ "type": "response.failed", "response": {
                "id": "resp_held", "object": "response", "status": "failed",
                "error": { "code": code, "message": message },
            } });
            ("response.failed", failed)
        }
    };
    sse::frame(Some(name), &data.to_string())
}

enum State {
    Waiting(Work),
    Streaming(BodyDataStream),
    Done,
}

// Opens the stream while the answer is still being looked for.
pub(crate) fn open(api: Api, work: Work) -> Response<Body> {
    let mut first = VecDeque::new();
    first.push_back(sign_of_life(api));
    let stream = futures_util::stream::unfold(
        (State::Waiting(work), first),
        move |(mut state, mut pending)| async move {
            loop {
                if let Some(bytes) = pending.pop_front() {
                    return Some((Ok::<_, axum::Error>(bytes), (state, pending)));
                }
                state = match state {
                    State::Waiting(mut work) => match timeout(EVERY, &mut work).await {
                        Err(_) => {
                            pending.push_back(sign_of_life(api));
                            State::Waiting(work)
                        }
                        Ok(response) if is_stream(&response) => {
                            State::Streaming(response.into_body().into_data_stream())
                        }
                        Ok(response) => {
                            pending.push_back(ending(api, response).await);
                            State::Done
                        }
                    },
                    State::Streaming(mut body) => {
                        let chunk = body.next().await?;
                        return Some((chunk, (State::Streaming(body), pending)));
                    }
                    State::Done => return None,
                };
            }
        },
    );
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

// A sign of life also while the vendor's stream has begun and pauses. The stream behind only ever
// yields whole events, so one can go in between.
pub(crate) fn keep(api: Api, response: Response<Body>) -> Response<Body> {
    if !is_stream(&response) {
        return response;
    }
    let (parts, body) = response.into_parts();
    let stream =
        futures_util::stream::unfold(Some(body.into_data_stream()), move |body| async move {
            let mut body = body?;
            // `next` on a stream loses nothing when it is dropped half way.
            match timeout(EVERY, body.next()).await {
                Err(_) => Some((Ok(sign_of_life(api)), Some(body))),
                Ok(Some(Ok(chunk))) => Some((Ok(chunk), Some(body))),
                Ok(Some(Err(error))) => Some((Err(error), None)),
                Ok(None) => None::<(Result<Bytes, axum::Error>, _)>,
            }
        });
    Response::from_parts(parts, Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_refusal_after_the_stream_is_open_ends_it_in_the_clients_form() {
        let refusal = Response::builder()
            .status(429)
            .body(Body::from(r#"{"error":{"message":"used up"}}"#))
            .unwrap_or_default();
        let response = open(Api::Messages, Box::pin(async { refusal }));
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("event: ping"), "{text}");
        assert!(text.contains("\"used up\""), "{text}");
    }
}
