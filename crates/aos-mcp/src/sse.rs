#[derive(Debug, Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data
                    .push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            } else if line == "data" {
                self.data.push(String::new());
            }
        }
        events
    }

    pub(crate) fn pending_bytes(&self) -> usize {
        self.buf.len() + self.data.iter().map(String::len).sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_any_chunking_and_ignore_other_fields() {
        let text = b"event: message\r\nid: 1\r\n: comment\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\nretry: 5\n\ndata: x\n\n";
        for size in 1..text.len() {
            let mut p = SseParser::default();
            let mut out = Vec::new();
            for chunk in text.chunks(size) {
                out.extend(p.feed(chunk));
            }
            assert_eq!(out, ["{\"a\":\n1}", "x"], "chunk size {size}");
        }
    }
}
