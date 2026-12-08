use e06::sse::{Event, SseParser};

fn ev(event: Option<&str>, data: &str, id: Option<&str>) -> Event {
    Event {
        event: event.map(str::to_string),
        data: data.to_string(),
        id: id.map(str::to_string),
    }
}

fn feed_in_chunks(input: &[u8], sizes: &mut dyn FnMut() -> usize) -> Vec<Event> {
    let mut parser = SseParser::new();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        let end = (pos + sizes().max(1)).min(input.len());
        out.extend(parser.feed(&input[pos..end]));
        pos = end;
    }
    out
}

fn all_ways(input: &[u8]) -> Vec<Vec<Event>> {
    let mut results = Vec::new();
    results.push(feed_in_chunks(input, &mut || input.len()));
    results.push(feed_in_chunks(input, &mut || 1));
    for seed in 1..=40u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        results.push(feed_in_chunks(input, &mut || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % 7) as usize + 1
        }));
    }
    results
}

const CRLF_STREAM: &str = ": keep-alive\r\nevent: greet\r\ndata: h\u{e9}llo\r\ndata: \u{65e5}\u{672c}\u{8a9e} \u{1f600}\r\nid: 7\r\nretry: 100\r\nunknown: ignored\r\n\r\ndata: second\r\n\r\n";

#[test]
fn crlf_stream_every_chunking() {
    let expected = vec![
        ev(
            Some("greet"),
            "h\u{e9}llo\n\u{65e5}\u{672c}\u{8a9e} \u{1f600}",
            Some("7"),
        ),
        ev(None, "second", None),
    ];
    for got in all_ways(CRLF_STREAM.as_bytes()) {
        assert_eq!(got, expected);
    }
}

#[test]
fn lf_stream_every_chunking() {
    let input = CRLF_STREAM.replace("\r\n", "\n");
    let expected = vec![
        ev(
            Some("greet"),
            "h\u{e9}llo\n\u{65e5}\u{672c}\u{8a9e} \u{1f600}",
            Some("7"),
        ),
        ev(None, "second", None),
    ];
    for got in all_ways(input.as_bytes()) {
        assert_eq!(got, expected);
    }
}

#[test]
fn mixed_line_endings() {
    let input = "data: a\r\ndata: b\n\ndata: c\n\r\n\nevent: x\ndata: d\r\n\r\n";
    let expected = vec![
        ev(None, "a\nb", None),
        ev(None, "c", None),
        ev(Some("x"), "d", None),
    ];
    for got in all_ways(input.as_bytes()) {
        assert_eq!(got, expected);
    }
}

#[test]
fn only_one_leading_space_is_stripped() {
    let input = "data:tight\n\ndata:  two\n\ndata:\ttab\n\n";
    let expected = vec![
        ev(None, "tight", None),
        ev(None, " two", None),
        ev(None, "\ttab", None),
    ];
    for got in all_ways(input.as_bytes()) {
        assert_eq!(got, expected);
    }
}

#[test]
fn comments_and_unknown_fields_do_not_make_events() {
    let input = ": just a comment\n\nretry: 5\nfoo: bar\n\n:another\ndata: real\n\n";
    for got in all_ways(input.as_bytes()) {
        assert_eq!(got, vec![ev(None, "real", None)]);
    }
}

#[test]
fn events_are_returned_as_soon_as_complete() {
    let mut parser = SseParser::new();
    assert!(parser.feed(b"data: one\r").is_empty());
    assert!(parser.feed(b"\n").is_empty());
    assert_eq!(parser.feed(b"\r\ndata: tw"), vec![ev(None, "one", None)]);
    assert_eq!(parser.feed(b"o\n\n"), vec![ev(None, "two", None)]);
}

#[test]
fn code_point_split_inside_data_line() {
    let input = "data: \u{1f980}\u{1f980}\n\n".as_bytes();
    for cut in 1..input.len() {
        let mut parser = SseParser::new();
        let mut got = parser.feed(&input[..cut]);
        got.extend(parser.feed(&input[cut..]));
        assert_eq!(got, vec![ev(None, "\u{1f980}\u{1f980}", None)]);
    }
}
