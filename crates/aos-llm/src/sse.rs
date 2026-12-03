use std::collections::VecDeque;

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};

use crate::{Error, Result};

/// Invariant: `event` is never empty (defaults to `"message"`) and the event had at least one
/// `data` line. (test: src/sse.rs::tests::multi_line_data_joined_with_newline, src/sse.rs::tests::ping_and_comment_lines)
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Hazard: the parser never reconnects on its own; a POST stream must not auto-reconnect
/// (ADR-0008). Event names and data pass through as strings, `ping`/`error`/unknown events
/// included. (test: src/sse.rs::tests::error_event_passed_through, src/sse.rs::tests::unknown_event_type_passed_through)
/// Invariant: any split of the same bytes yields the same events. (test: src/sse.rs::tests::crlf_lf_and_cr_line_endings, src/sse.rs::tests::utf8_code_point_split_across_chunks)
#[derive(Debug, Default)]
pub struct SseParser {
    line: Vec<u8>,
    /// The previous line ended with CR; a directly following LF belongs to it, even across
    /// chunks. (test: src/sse.rs::tests::cr_at_chunk_boundary_then_lf)
    skip_lf: bool,
    event: Option<String>,
    data: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Invalid UTF-8 in a complete line is `Error::Stream`. (test: src/sse.rs::tests::invalid_utf8_is_stream_error)
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>> {
        let mut out = Vec::new();
        for &b in chunk {
            if std::mem::take(&mut self.skip_lf) && b == b'\n' {
                continue;
            }
            match b {
                b'\n' => self.end_line(&mut out)?,
                b'\r' => {
                    self.skip_lf = true;
                    self.end_line(&mut out)?;
                }
                _ => self.line.push(b),
            }
        }
        Ok(out)
    }

    /// An event not terminated by a blank line is dropped, per the SSE spec. (test: src/sse.rs::tests::unterminated_event_at_eof_dropped)
    pub fn finish(self) {}

    fn end_line(&mut self, out: &mut Vec<SseEvent>) -> Result<()> {
        let bytes = std::mem::take(&mut self.line);
        let line = String::from_utf8(bytes)
            .map_err(|e| Error::Stream(format!("invalid UTF-8 in SSE line: {e}")))?;
        if line.is_empty() {
            if let Some(data) = self.data.take() {
                let event = self.event.take().filter(|e| !e.is_empty());
                out.push(SseEvent {
                    event: event.unwrap_or_else(|| "message".to_owned()),
                    data,
                });
            }
            self.event = None;
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_str(), ""),
        };
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            },
            _ => {}
        }
        Ok(())
    }
}

struct State<S> {
    bytes: std::pin::Pin<Box<S>>,
    parser: SseParser,
    queue: VecDeque<SseEvent>,
    done: bool,
}

/// After the first error item the stream ends. (unchecked)
pub fn events<S>(bytes: S) -> impl Stream<Item = Result<SseEvent>>
where
    S: Stream<Item = Result<Bytes>>,
{
    let state = State {
        bytes: Box::pin(bytes),
        parser: SseParser::new(),
        queue: VecDeque::new(),
        done: false,
    };
    stream::unfold(state, |mut st| async move {
        loop {
            if let Some(ev) = st.queue.pop_front() {
                return Some((Ok(ev), st));
            }
            if st.done {
                return None;
            }
            match st.bytes.next().await {
                None => return None,
                Some(Err(e)) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                Some(Ok(chunk)) => match st.parser.push(&chunk) {
                    Ok(evs) => st.queue.extend(evs),
                    Err(e) => {
                        st.done = true;
                        return Some((Err(e), st));
                    }
                },
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
        }
    }

    fn whole(input: &[u8]) -> Vec<SseEvent> {
        SseParser::new().push(input).unwrap()
    }

    fn split_at(input: &[u8], sizes: &[usize]) -> Vec<SseEvent> {
        let mut p = SseParser::new();
        let mut out = Vec::new();
        let mut rest = input;
        for &n in sizes.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let n = n.min(rest.len());
            out.extend(p.push(&rest[..n]).unwrap());
            rest = &rest[n..];
        }
        out
    }

    fn assert_split_invariant(input: &[u8], expected: &[SseEvent]) {
        assert_eq!(whole(input), expected);
        assert_eq!(split_at(input, &[1]), expected);
        assert_eq!(split_at(input, &[2, 3, 1, 5]), expected);
        assert_eq!(split_at(input, &[7]), expected);
    }

    #[test]
    fn utf8_code_point_split_across_chunks() {
        let input = "event: m\ndata: héllo €\n\n".as_bytes();
        assert_split_invariant(input, &[ev("m", "héllo €")]);
    }

    #[test]
    fn crlf_lf_and_cr_line_endings() {
        assert_split_invariant(b"event: a\r\ndata: 1\r\n\r\n", &[ev("a", "1")]);
        assert_split_invariant(b"event: a\ndata: 1\n\n", &[ev("a", "1")]);
        assert_split_invariant(b"event: a\rdata: 1\r\r", &[ev("a", "1")]);
    }

    #[test]
    fn cr_at_chunk_boundary_then_lf() {
        let mut p = SseParser::new();
        assert!(p.push(b"data: x\r").unwrap().is_empty());
        assert!(p.push(b"\n").unwrap().is_empty());
        assert_eq!(p.push(b"\r\n").unwrap(), vec![ev("message", "x")]);
    }

    #[test]
    fn multi_line_data_joined_with_newline() {
        assert_split_invariant(
            b"data: a\ndata:b\ndata\ndata:  c\n\n",
            &[ev("message", "a\nb\n\n c")],
        );
    }

    #[test]
    fn ping_and_comment_lines() {
        let input = b": keepalive\nevent: ping\ndata: {\"type\": \"ping\"}\nid: 7\nretry: 100\n\n: tail\n\n";
        assert_split_invariant(input, &[ev("ping", "{\"type\": \"ping\"}")]);
    }

    #[test]
    fn error_event_passed_through() {
        let input = b"event: error\ndata: {\"type\":\"error\"}\n\n";
        assert_split_invariant(input, &[ev("error", "{\"type\":\"error\"}")]);
    }

    #[test]
    fn unknown_event_type_passed_through() {
        assert_split_invariant(b"event: brand_new\ndata: {}\n\n", &[ev("brand_new", "{}")]);
    }

    #[test]
    fn unterminated_event_at_eof_dropped() {
        let mut p = SseParser::new();
        let evs = p.push(b"event: a\ndata: 1\n\nevent: b\ndata: 2\n").unwrap();
        assert_eq!(evs, vec![ev("a", "1")]);
        p.finish();
    }

    #[test]
    fn invalid_utf8_is_stream_error() {
        let mut p = SseParser::new();
        let err = p.push(b"data: \xff\xfe\n").unwrap_err();
        assert!(matches!(err, Error::Stream(_)));
    }

    #[tokio::test]
    async fn byte_stream_adapter_yields_events() {
        let chunks: Vec<Result<Bytes>> = vec![
            Ok(Bytes::from_static(b"event: a\nda")),
            Ok(Bytes::from_static(b"ta: 1\n\nevent: b\ndata: 2\n\n")),
        ];
        let got: Vec<_> = events(stream::iter(chunks)).collect().await;
        let got: Vec<SseEvent> = got.into_iter().collect::<Result<_>>().unwrap();
        assert_eq!(got, vec![ev("a", "1"), ev("b", "2")]);

        let bad: Vec<Result<Bytes>> = vec![Ok(Bytes::from_static(b"data: \xff\n\n"))];
        let got: Vec<_> = events(stream::iter(bad)).collect().await;
        assert_eq!(got.len(), 1);
        assert!(matches!(got[0], Err(Error::Stream(_))));
    }
}
