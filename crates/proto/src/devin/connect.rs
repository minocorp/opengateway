use std::io::{Read as _, Write as _};

use bytes::Bytes;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::Deserialize;

use crate::codec::DecodeError;
use crate::error::{ErrorBody, ErrorKind};

const FLAG_COMPRESSED: u8 = 0x01;
const FLAG_END_STREAM: u8 = 0x02;
const MAX_FRAME_PAYLOAD: usize = 16 * 1024 * 1024;
const HEADER_LEN: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub code: String,
    pub message: String,
}

impl ConnectError {
    pub fn into_error_body(self) -> ErrorBody {
        // Devin reports content-policy blocks as Connect permission_denied; mapping them to 403
        // causes clients such as Claude Code to treat them as authentication failures.
        let content_policy = self.code == "permission_denied"
            && self.message.to_ascii_lowercase().contains("content policy");
        let (status, kind) = if content_policy {
            (400, ErrorKind::InvalidRequest)
        } else {
            match self.code.as_str() {
                "invalid_argument" | "failed_precondition" | "out_of_range" => {
                    (400, ErrorKind::InvalidRequest)
                }
                "unauthenticated" => (401, ErrorKind::Authentication),
                "permission_denied" => (403, ErrorKind::Permission),
                "not_found" => (404, ErrorKind::NotFound),
                "resource_exhausted" => (429, ErrorKind::RateLimit),
                "unavailable" => (503, ErrorKind::Overloaded),
                "deadline_exceeded" => (504, ErrorKind::Server),
                _ => (502, ErrorKind::Server),
            }
        };
        let message = if self.message.is_empty() {
            self.code
        } else {
            format!("{}: {}", self.code, self.message)
        };
        ErrorBody::new(status, kind, message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Message(Vec<u8>),
    EndStream(Option<ConnectError>),
}

pub fn encode_frame(payload: &[u8]) -> Result<Bytes, DecodeError> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(payload)
        .map_err(|error| DecodeError::Event(format!("gzip encode failed: {error}")))?;
    let compressed = gz
        .finish()
        .map_err(|error| DecodeError::Event(format!("gzip finish failed: {error}")))?;
    let len = u32::try_from(compressed.len())
        .map_err(|_| DecodeError::Event("connect frame exceeds u32 length".to_owned()))?;
    let mut frame = Vec::with_capacity(HEADER_LEN + compressed.len());
    frame.push(FLAG_COMPRESSED);
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&compressed);
    Ok(Bytes::from(frame))
}

#[derive(Debug, Default)]
pub struct FrameParser {
    buffer: Vec<u8>,
}

impl FrameParser {
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while self.buffer.len() >= HEADER_LEN {
            let Some(&flags) = self.buffer.first() else {
                break;
            };
            let Some(len_bytes) = self.buffer.get(1..HEADER_LEN) else {
                break;
            };
            let len_arr: [u8; 4] = len_bytes
                .try_into()
                .map_err(|_| DecodeError::Event("bad connect frame header".to_owned()))?;
            let len = usize::try_from(u32::from_be_bytes(len_arr))
                .map_err(|_| DecodeError::Event("connect frame length overflow".to_owned()))?;
            if len > MAX_FRAME_PAYLOAD {
                return Err(DecodeError::Event(format!(
                    "connect frame length {len} exceeds {MAX_FRAME_PAYLOAD}"
                )));
            }
            let total = HEADER_LEN
                .checked_add(len)
                .ok_or_else(|| DecodeError::Event("connect frame length overflow".to_owned()))?;
            if self.buffer.len() < total {
                break;
            }
            let Some(raw) = self.buffer.get(HEADER_LEN..total) else {
                break;
            };
            let payload = if flags & FLAG_COMPRESSED != 0 {
                gunzip_bounded(raw)?
            } else {
                raw.to_vec()
            };
            self.buffer.drain(..total);
            if flags & FLAG_END_STREAM != 0 {
                frames.push(Frame::EndStream(parse_end_stream(&payload)?));
            } else {
                frames.push(Frame::Message(payload));
            }
        }
        Ok(frames)
    }

    pub fn has_pending(&self) -> bool {
        !self.buffer.is_empty()
    }
}

fn gunzip_bounded(input: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut decoder = GzDecoder::new(input);
    let mut out = Vec::new();
    let mut limited = (&mut decoder).take((MAX_FRAME_PAYLOAD as u64) + 1);
    limited
        .read_to_end(&mut out)
        .map_err(|error| DecodeError::Event(format!("gzip decode failed: {error}")))?;
    if out.len() > MAX_FRAME_PAYLOAD {
        return Err(DecodeError::Event(format!(
            "decompressed connect frame exceeds {MAX_FRAME_PAYLOAD}"
        )));
    }
    Ok(out)
}

#[derive(Deserialize)]
struct EndStreamTrailer {
    #[serde(default)]
    error: Option<TrailerError>,
}

#[derive(Deserialize)]
struct TrailerError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

fn parse_end_stream(payload: &[u8]) -> Result<Option<ConnectError>, DecodeError> {
    let trimmed = std::str::from_utf8(payload)
        .map_err(|error| DecodeError::Event(format!("invalid utf-8 in connect trailer: {error}")))?
        .trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(None);
    }
    let trailer: EndStreamTrailer = serde_json::from_str(trimmed)?;
    Ok(trailer
        .error
        .filter(|error| !error.code.is_empty())
        .map(|error| ConnectError {
            code: error.code,
            message: error.message,
        }))
}
