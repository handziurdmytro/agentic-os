use e06::sse::{Event, SseParser};

#[test]
fn single_event_lf() {
    let mut parser = SseParser::new();
    let events = parser.feed(b"data: hello\n\n");
    assert_eq!(
        events,
        vec![Event {
            event: None,
            data: "hello".to_string(),
            id: None,
        }]
    );
}

#[test]
fn incomplete_event_is_held_back() {
    let mut parser = SseParser::new();
    assert!(parser.feed(b"data: par").is_empty());
    assert!(parser.feed(b"tial\n").is_empty());
    let events = parser.feed(b"\n");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "partial");
}
