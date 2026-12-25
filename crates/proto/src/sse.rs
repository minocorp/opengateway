use bytes::{Bytes, BytesMut};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub event: Option<String>,
    pub data: String,
}

// A stream cut into its events, each with its bytes as they came.
#[derive(Debug, Default)]
pub struct Events {
    buffer: BytesMut,
    searched: usize,
}

impl Events {
    pub fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    pub fn take(&mut self) -> Option<Bytes> {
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

    // What no blank line has closed yet.
    pub fn rest(&mut self) -> BytesMut {
        self.searched = 0;
        self.buffer.split()
    }
}

pub fn frame(event: Option<&str>, data: &str) -> Bytes {
    let mut out = String::new();
    if let Some(event) = event {
        out.push_str("event: ");
        out.push_str(event);
        out.push('\n');
    }
    for line in data.split('\n') {
        out.push_str("data: ");
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    Bytes::from(out)
}

pub fn parse(raw: &[u8]) -> Option<Frame> {
    let text = String::from_utf8_lossy(raw);
    let mut event = None;
    let mut data: Option<String> = None;
    for line in text.lines() {
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => event = Some(value.to_owned()),
            "data" => match &mut data {
                Some(existing) => {
                    existing.push('\n');
                    existing.push_str(value);
                }
                None => data = Some(value.to_owned()),
            },
            _ => {}
        }
    }
    data.map(|data| Frame { event, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_across_chunks_are_put_together() {
        let mut events = Events::default();
        events.push(b"event: ping\nda");
        assert_eq!(events.take(), None);
        events.push(b"ta: {}\r\n\r\ndata: [DONE]\n\n");
        let found: Vec<Frame> = std::iter::from_fn(|| events.take())
            .filter_map(|raw| parse(&raw))
            .collect();
        assert_eq!(
            found,
            vec![
                Frame {
                    event: Some("ping".to_owned()),
                    data: "{}".to_owned()
                },
                Frame {
                    event: None,
                    data: "[DONE]".to_owned()
                },
            ]
        );
    }

    #[test]
    fn ignores_comment_only_frames() {
        assert_eq!(parse(b": keep-alive\n\n"), None);
    }

    #[test]
    fn frame_round_trips_through_parser() {
        let found = parse(&frame(Some("message_stop"), "{\"a\":1}"));
        assert_eq!(found.map(|f| f.data).as_deref(), Some("{\"a\":1}"));
    }
}
