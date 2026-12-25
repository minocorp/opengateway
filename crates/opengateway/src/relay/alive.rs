use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use futures_util::StreamExt as _;
use proto::error::{ErrorBody, ErrorKind};
use proto::{Api, sse};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::vendor;

const EVERY: Duration = Duration::from_secs(10);

pub(super) type Work = Pin<Box<dyn Future<Output = Response<Body>> + Send>>;

// Claude Code counts ping events. Codex ignores SSE comments and counts an event it does not know.
// Measured with Claude Code 2.1.358 and Codex 0.180.0.
fn sign_of_life(api: Api) -> Bytes {
    let name = match api {
        Api::Messages => "ping",
        Api::Responses => "keepalive",
    };
    sse::frame(Some(name), &json!({ "type": name }).to_string())
}

pub(super) fn event_stream(body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}

pub(super) fn is_event_stream(headers: &HeaderMap) -> bool {
    crate::header(headers, header::CONTENT_TYPE).is_some_and(|v| v.starts_with("text/event-stream"))
}

fn is_stream(response: &Response<Body>) -> bool {
    response.status() == StatusCode::OK && is_event_stream(response.headers())
}

// It is too late for a status. The client's own error form ends the stream, and its retry is
// decided anew and gets the status then.
async fn ending(api: Api, response: Response<Body>) -> Bytes {
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let message = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.pointer("/error/message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "No account answered.".to_owned());
    let kind = if vendor::is_about_length(&body) {
        ErrorKind::TooLong
    } else if status == 400 {
        ErrorKind::InvalidRequest
    } else {
        ErrorKind::Server
    };
    ErrorBody::new(status, kind, message).sse(api)
}

enum State {
    Waiting(Work),
    Streaming(BodyDataStream),
    Done,
}

// Opens the stream while an answer is still being looked for.
pub(super) fn open(api: Api, work: Work) -> Response<Body> {
    let start = (State::Waiting(work), VecDeque::from([sign_of_life(api)]));
    let stream = futures_util::stream::unfold(start, move |(mut state, mut pending)| async move {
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
    });
    event_stream(Body::from_stream(stream))
}

// A sign of life also while an answer that has begun pauses. What comes from behind is always a
// whole event, so one can go in between.
pub(super) fn keep(api: Api, response: Response<Body>) -> Response<Body> {
    if !is_stream(&response) {
        return response;
    }
    let (parts, body) = response.into_parts();
    let stream =
        futures_util::stream::unfold(Some(body.into_data_stream()), move |body| async move {
            let mut body = body?;
            match timeout(EVERY, body.next()).await {
                Err(_) => Some((Ok(sign_of_life(api)), Some(body))),
                Ok(Some(Ok(chunk))) => Some((Ok(chunk), Some(body))),
                Ok(Some(Err(error))) => Some((Err(error), None)),
                Ok(None) => None,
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
            .unwrap();
        let response = open(Api::Messages, Box::pin(async { refusal }));
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("event: ping"), "{text}");
        assert!(text.contains("event: error"), "{text}");
        assert!(text.contains("\"used up\""), "{text}");
    }

    #[tokio::test]
    async fn codex_hears_that_a_question_is_too_long_after_the_stream_is_open() {
        let refusal = Response::builder()
            .status(400)
            .body(Body::from(
                r#"{"error":{"message":"prompt is too long: 9"}}"#,
            ))
            .unwrap();
        let response = open(Api::Responses, Box::pin(async { refusal }));
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("context_length_exceeded"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_in_an_answer_is_filled_with_signs_of_life() {
        let slow = futures_util::stream::once(async {
            tokio::time::sleep(Duration::from_secs(25)).await;
            Ok::<_, std::io::Error>(Bytes::from_static(b"data: 1\n\n"))
        });
        let response = keep(Api::Responses, event_stream(Body::from_stream(slow)));
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert_eq!(text.matches("event: keepalive").count(), 2, "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_long_in_coming_is_waited_for_with_signs_of_life() {
        let work = Box::pin(async {
            tokio::time::sleep(Duration::from_secs(25)).await;
            event_stream(Body::from("data: 1\n\n"))
        });
        let body = to_bytes(open(Api::Messages, work).into_body(), 4096).await;
        let ping = "event: ping\ndata: {\"type\":\"ping\"}\n\n";
        assert_eq!(body.unwrap(), format!("{}data: 1\n\n", ping.repeat(3)));
    }

    #[tokio::test]
    async fn an_ending_says_whether_asking_again_may_help() {
        let ends = async |status, body: &'static str| {
            let refusal = Response::builder().status(status).body(Body::from(body));
            let ending = ending(Api::Messages, refusal.unwrap()).await;
            String::from_utf8(ending.to_vec()).unwrap()
        };
        let invalid = ends(400, r#"{"error":{"message":"ids"}}"#).await;
        assert!(invalid.contains("invalid_request_error"), "{invalid}");
        let unknown = ends(502, "<html>").await;
        assert!(unknown.contains("api_error"), "{unknown}");
        assert!(unknown.contains("No account answered."), "{unknown}");
    }
}
