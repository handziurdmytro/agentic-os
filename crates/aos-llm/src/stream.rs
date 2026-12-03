use std::collections::BTreeMap;

use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::api_error::{ResponseMeta, api_error};
use crate::sse::SseEvent;
use crate::types::content::ContentBlock;
use crate::types::response::{MessageResponse, StopReason, Usage};
use crate::{Error, Result};

/// Invariant: unknown event types are `Unknown`, never an error. (test: src/stream.rs::tests::unknown_event_and_block_kept)
/// `Error` holds the API error the stream reported. (test: src/stream.rs::tests::error_event_returns_api_error)
#[derive(Debug)]
#[non_exhaustive]
pub enum StreamEvent {
    MessageStart {
        message: MessageResponse,
    },
    ContentBlockStart {
        index: usize,
        content_block: ContentBlock,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        stop_reason: Option<StopReason>,
        stop_sequence: Option<String>,
        stop_details: Option<Value>,
        /// Cumulative usage fields; only its non-null fields overwrite `message_start` usage.
        /// (test: src/stream.rs::tests::message_delta_usage_overwrites)
        usage: Value,
    },
    MessageStop,
    Ping,
    Error(Error),
    Unknown {
        event: String,
        data: Value,
    },
}

/// Invariant: a delta of unknown type, or missing its payload field, is `Unknown` with the raw
/// JSON. (test: src/stream.rs::tests::unknown_delta_ignored_and_counted)
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Delta {
    Text { text: String },
    InputJson { partial_json: String },
    Thinking { thinking: String },
    Signature { signature: String },
    Citations { citation: Value },
    Unknown(Value),
}

impl Delta {
    fn from_value(v: Value) -> Self {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let known = match v.get("type").and_then(Value::as_str) {
            Some("text_delta") => s("text").map(|text| Delta::Text { text }),
            Some("input_json_delta") => {
                s("partial_json").map(|partial_json| Delta::InputJson { partial_json })
            }
            Some("thinking_delta") => s("thinking").map(|thinking| Delta::Thinking { thinking }),
            Some("signature_delta") => {
                s("signature").map(|signature| Delta::Signature { signature })
            }
            Some("citations_delta") => v
                .get("citation")
                .cloned()
                .map(|citation| Delta::Citations { citation }),
            _ => None,
        };
        known.unwrap_or(Delta::Unknown(v))
    }
}

#[derive(Deserialize)]
struct StartWire {
    message: MessageResponse,
}

#[derive(Deserialize)]
struct BlockStartWire {
    index: usize,
    content_block: ContentBlock,
}

#[derive(Deserialize)]
struct BlockDeltaWire {
    index: usize,
    delta: Value,
}

#[derive(Deserialize)]
struct IndexWire {
    index: usize,
}

#[derive(Deserialize, Default)]
struct MsgDeltaInner {
    #[serde(default)]
    stop_reason: Option<StopReason>,
    #[serde(default)]
    stop_sequence: Option<String>,
    #[serde(default)]
    stop_details: Option<Value>,
}

#[derive(Deserialize)]
struct MsgDeltaWire {
    #[serde(default)]
    delta: MsgDeltaInner,
    #[serde(default)]
    usage: Value,
}

fn wire<T: serde::de::DeserializeOwned>(v: Value, context: &'static str) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error::decode(context, &e))
}

impl StreamEvent {
    /// Decodes by the JSON `type`, falling back to the SSE event name. Malformed JSON or a known
    /// event with a malformed payload is `Error::Decode`. (test: src/stream.rs::tests::malformed_json_is_decode_error)
    pub fn from_sse(sse: &SseEvent) -> Result<Self> {
        let data: Value =
            serde_json::from_str(&sse.data).map_err(|e| Error::decode("stream event", &e))?;
        let ty = data
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&sse.event)
            .to_owned();
        Ok(match ty.as_str() {
            "message_start" => {
                let w: StartWire = wire(data, "message_start event")?;
                Self::MessageStart { message: w.message }
            }
            "content_block_start" => {
                let w: BlockStartWire = wire(data, "content_block_start event")?;
                Self::ContentBlockStart {
                    index: w.index,
                    content_block: w.content_block,
                }
            }
            "content_block_delta" => {
                let w: BlockDeltaWire = wire(data, "content_block_delta event")?;
                Self::ContentBlockDelta {
                    index: w.index,
                    delta: Delta::from_value(w.delta),
                }
            }
            "content_block_stop" => {
                let w: IndexWire = wire(data, "content_block_stop event")?;
                Self::ContentBlockStop { index: w.index }
            }
            "message_delta" => {
                let w: MsgDeltaWire = wire(data, "message_delta event")?;
                Self::MessageDelta {
                    stop_reason: w.delta.stop_reason,
                    stop_sequence: w.delta.stop_sequence,
                    stop_details: w.delta.stop_details,
                    usage: w.usage,
                }
            }
            "message_stop" => Self::MessageStop,
            "ping" => Self::Ping,
            "error" => Self::Error(api_error(
                None,
                sse.data.as_bytes(),
                ResponseMeta::default(),
            )),
            _ => Self::Unknown { event: ty, data },
        })
    }
}

/// Invariant: `finish` succeeds only after `message_start` and `message_stop`. (test: src/stream.rs::tests::missing_message_stop_is_incomplete)
/// Tool input JSON is parsed only in `finish`. (test: src/stream.rs::tests::input_json_parsed_at_finish)
/// Blocks are kept as raw JSON and typed once in `finish`, so the result equals the non-streaming
/// message, thinking blocks (sent back unchanged) and unknown blocks included.
/// (test: crates/aos-llm/tests/stream_fixtures.rs::thinking_transcript_round_trips, src/stream.rs::tests::unknown_event_and_block_kept)
#[derive(Debug, Default)]
pub struct Accumulator {
    message: Option<MessageResponse>,
    blocks: Vec<Value>,
    json: BTreeMap<usize, String>,
    stopped: bool,
    ignored: u64,
}

impl Accumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count of dropped deltas of unknown type. (test: src/stream.rs::tests::unknown_delta_ignored_and_counted)
    pub fn ignored_deltas(&self) -> u64 {
        self.ignored
    }

    fn block(&mut self, index: usize) -> Result<&mut Value> {
        self.blocks
            .get_mut(index)
            .ok_or_else(|| Error::Stream(format!("delta for unknown content block {index}")))
    }

    pub fn push(&mut self, ev: StreamEvent) -> Result<()> {
        match ev {
            StreamEvent::Error(e) => return Err(e),
            StreamEvent::MessageStart { mut message } => {
                if self.message.is_some() {
                    return Err(Error::Stream("duplicate message_start".into()));
                }
                let content = std::mem::take(&mut message.content);
                self.blocks = content
                    .iter()
                    .map(serde_json::to_value)
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|e| Error::decode("content block", &e))?;
                self.message = Some(message);
            }
            StreamEvent::ContentBlockStart {
                index,
                content_block,
            } => {
                self.require_started()?;
                if index != self.blocks.len() {
                    return Err(Error::Stream(format!(
                        "content block {index} started out of order"
                    )));
                }
                let v = serde_json::to_value(&content_block)
                    .map_err(|e| Error::decode("content block", &e))?;
                self.blocks.push(v);
            }
            StreamEvent::ContentBlockDelta { index, delta } => {
                self.require_started()?;
                self.apply_delta(index, delta)?;
            }
            StreamEvent::MessageDelta {
                stop_reason,
                stop_sequence,
                stop_details,
                usage,
            } => {
                let msg = self.message.as_mut().ok_or_else(not_started)?;
                if stop_reason.is_some() {
                    msg.stop_reason = stop_reason;
                }
                if stop_sequence.is_some() {
                    msg.stop_sequence = stop_sequence;
                }
                if stop_details.is_some() {
                    msg.stop_details = stop_details;
                }
                merge_usage(&mut msg.usage, &usage)?;
            }
            StreamEvent::MessageStop => {
                self.require_started()?;
                self.stopped = true;
            }
            StreamEvent::ContentBlockStop { .. } | StreamEvent::Ping => {}
            StreamEvent::Unknown { event, .. } => {
                tracing::debug!(event = %event, "ignoring unknown stream event");
            }
        }
        Ok(())
    }

    fn require_started(&self) -> Result<()> {
        if self.message.is_some() {
            Ok(())
        } else {
            Err(not_started())
        }
    }

    fn apply_delta(&mut self, index: usize, delta: Delta) -> Result<()> {
        match delta {
            Delta::Text { text } => append(self.block(index)?, "text", &text, index),
            Delta::Thinking { thinking } => {
                append(self.block(index)?, "thinking", &thinking, index)
            }
            Delta::Signature { signature } => {
                self.block(index)?["signature"] = Value::String(signature);
                Ok(())
            }
            Delta::Citations { citation } => {
                let block = self.block(index)?;
                match block.get_mut("citations") {
                    Some(Value::Array(a)) => a.push(citation),
                    _ => block["citations"] = Value::Array(vec![citation]),
                }
                Ok(())
            }
            Delta::InputJson { partial_json } => {
                self.block(index)?;
                self.json.entry(index).or_default().push_str(&partial_json);
                Ok(())
            }
            Delta::Unknown(v) => {
                self.ignored += 1;
                let ty = v.get("type").and_then(Value::as_str).unwrap_or("?");
                tracing::warn!(index, delta_type = ty, "ignoring unknown stream delta");
                Ok(())
            }
        }
    }

    pub fn finish(mut self) -> Result<MessageResponse> {
        let incomplete = || Error::Stream("incomplete stream".into());
        if !self.stopped {
            return Err(incomplete());
        }
        let mut msg = self.message.take().ok_or_else(incomplete)?;
        for (index, buf) in std::mem::take(&mut self.json) {
            let input: Value = if buf.trim().is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_str(&buf).map_err(|_| {
                    Error::Stream(format!("invalid tool input JSON in content block {index}"))
                })?
            };
            self.block(index)?["input"] = input;
        }
        msg.content = self
            .blocks
            .into_iter()
            .map(|v| serde_json::from_value(v).map_err(|e| Error::decode("content block", &e)))
            .collect::<Result<_>>()?;
        Ok(msg)
    }
}

fn not_started() -> Error {
    Error::Stream("event before message_start".into())
}

fn append(block: &mut Value, field: &str, s: &str, index: usize) -> Result<()> {
    match block.get_mut(field) {
        Some(Value::String(cur)) => cur.push_str(s),
        None | Some(Value::Null) => block[field] = Value::String(s.to_owned()),
        Some(_) => {
            return Err(Error::Stream(format!(
                "content block {index}: field `{field}` is not a string"
            )));
        }
    }
    Ok(())
}

/// Overwrites only the fields of `usage` that `delta` carries non-null. (test: src/stream.rs::tests::message_delta_usage_overwrites)
pub(crate) fn merge_usage(usage: &mut Usage, delta: &Value) -> Result<()> {
    let Some(d) = delta.as_object() else {
        return Ok(());
    };
    let mut cur = serde_json::to_value(&*usage).map_err(|e| Error::decode("usage", &e))?;
    if let Some(o) = cur.as_object_mut() {
        for (k, v) in d.iter().filter(|(_, v)| !v.is_null()) {
            o.insert(k.clone(), v.clone());
        }
    }
    *usage = serde_json::from_value(cur).map_err(|e| Error::decode("usage", &e))?;
    Ok(())
}

/// The first error ends it. (unchecked)
pub async fn accumulate(events: impl Stream<Item = Result<SseEvent>>) -> Result<MessageResponse> {
    let mut events = Box::pin(events);
    let mut acc = Accumulator::new();
    while let Some(item) = events.next().await {
        acc.push(StreamEvent::from_sse(&item?)?)?;
    }
    acc.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiErrorKind;
    use serde_json::json;

    fn start() -> StreamEvent {
        StreamEvent::MessageStart {
            message: serde_json::from_value(json!({
                "id": "msg_1", "role": "assistant", "model": "m", "content": [],
                "usage": {"input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 5}
            }))
            .unwrap(),
        }
    }

    fn block(v: Value) -> StreamEvent {
        StreamEvent::ContentBlockStart {
            index: 0,
            content_block: serde_json::from_value(v).unwrap(),
        }
    }

    fn delta(index: usize, d: Delta) -> StreamEvent {
        StreamEvent::ContentBlockDelta { index, delta: d }
    }

    fn stop(usage: Value) -> [StreamEvent; 2] {
        [
            StreamEvent::MessageDelta {
                stop_reason: Some(StopReason::EndTurn),
                stop_sequence: None,
                stop_details: None,
                usage,
            },
            StreamEvent::MessageStop,
        ]
    }

    fn run(evs: Vec<StreamEvent>) -> Result<MessageResponse> {
        let mut acc = Accumulator::new();
        for e in evs {
            acc.push(e)?;
        }
        acc.finish()
    }

    fn json_delta(s: &str) -> Delta {
        Delta::InputJson {
            partial_json: s.into(),
        }
    }

    #[test]
    fn text_deltas_accumulate() {
        let mut evs = vec![start(), block(json!({"type":"text","text":""}))];
        for t in ["a", "b"] {
            evs.push(delta(0, Delta::Text { text: t.into() }));
        }
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        assert_eq!(m.content, vec![ContentBlock::text("ab")]);
        assert_eq!(m.stop_reason, Some(StopReason::EndTurn));
    }

    #[test]
    fn input_json_parsed_at_finish() {
        let mut evs = vec![
            start(),
            block(json!({"type":"tool_use","id":"t","name":"n","input":{}})),
            delta(0, json_delta("{\"a\":")),
            delta(0, json_delta("1}")),
        ];
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        let ContentBlock::ToolUse(t) = &m.content[0] else {
            panic!("not tool_use")
        };
        assert_eq!(t.input, json!({"a": 1}));

        let mut evs = vec![
            start(),
            block(json!({"type":"server_tool_use","id":"s","name":"web_search","input":{}})),
            delta(0, json_delta("{\"q\":\"x\"}")),
        ];
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        let ContentBlock::Unknown(r) = &m.content[0] else {
            panic!("not raw")
        };
        assert_eq!(r.0["input"], json!({"q": "x"}));
    }

    #[test]
    fn empty_input_json_is_empty_object() {
        let mut evs = vec![
            start(),
            block(json!({"type":"tool_use","id":"t","name":"n","input":{}})),
            delta(0, json_delta("")),
        ];
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        let ContentBlock::ToolUse(t) = &m.content[0] else {
            panic!("not tool_use")
        };
        assert_eq!(t.input, json!({}));
    }

    #[test]
    fn invalid_tool_json_is_stream_error() {
        let mut evs = vec![
            start(),
            block(json!({"type":"tool_use","id":"t","name":"n","input":{}})),
            delta(0, json_delta("{\"a\":SECRET")),
        ];
        evs.extend(stop(json!({})));
        let e = run(evs).unwrap_err();
        assert!(matches!(&e, Error::Stream(s) if s.contains('0')), "{e:?}");
        assert!(!e.to_string().contains("SECRET"));
    }

    #[test]
    fn thinking_and_signature_deltas_applied() {
        let mut evs = vec![
            start(),
            block(json!({"type":"thinking","thinking":""})),
            delta(
                0,
                Delta::Thinking {
                    thinking: "hm".into(),
                },
            ),
            delta(
                0,
                Delta::Thinking {
                    thinking: "m".into(),
                },
            ),
            delta(
                0,
                Delta::Signature {
                    signature: "sig".into(),
                },
            ),
        ];
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        let ContentBlock::Thinking(r) = &m.content[0] else {
            panic!("not thinking")
        };
        assert_eq!(
            r.0,
            json!({"type":"thinking","thinking":"hmm","signature":"sig"})
        );
    }

    #[test]
    fn message_delta_usage_overwrites() {
        let mut evs = vec![start()];
        evs.extend(stop(json!({"output_tokens": 77, "input_tokens": null})));
        let m = run(evs).unwrap();
        assert_eq!(m.usage.output_tokens, 77);
        assert_eq!(m.usage.input_tokens, 10);
        assert_eq!(m.usage.cache_read_input_tokens, 5);
    }

    #[test]
    fn unknown_event_and_block_kept() {
        let sse = SseEvent {
            event: "novel".into(),
            data: r#"{"type":"novel","x":1}"#.into(),
        };
        let ev = StreamEvent::from_sse(&sse).unwrap();
        assert!(matches!(&ev, StreamEvent::Unknown { event, .. } if event == "novel"));
        let mut evs = vec![start(), ev, block(json!({"type":"mystery","a":[1]}))];
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        assert_eq!(
            serde_json::to_value(&m.content).unwrap(),
            json!([{"type":"mystery","a":[1]}])
        );
    }

    #[test]
    fn unknown_delta_ignored_and_counted() {
        let d = Delta::from_value(json!({"type":"mystery_delta","v":1}));
        assert!(matches!(d, Delta::Unknown(_)));
        let mut acc = Accumulator::new();
        acc.push(start()).unwrap();
        acc.push(block(json!({"type":"text","text":""}))).unwrap();
        acc.push(delta(0, d)).unwrap();
        assert_eq!(acc.ignored_deltas(), 1);
        for e in stop(json!({})) {
            acc.push(e).unwrap();
        }
        assert_eq!(acc.finish().unwrap().content, vec![ContentBlock::text("")]);
    }

    #[test]
    fn citations_delta_appends_to_block() {
        let c1 = json!({"type":"char_location","cited_text":"a","document_index":0});
        let c2 = json!({"type":"char_location","cited_text":"b","document_index":1});
        let mut evs = vec![start(), block(json!({"type":"text","text":""}))];
        evs.push(delta(
            0,
            Delta::Citations {
                citation: c1.clone(),
            },
        ));
        evs.push(delta(
            0,
            Delta::Citations {
                citation: c2.clone(),
            },
        ));
        evs.extend(stop(json!({})));
        let m = run(evs).unwrap();
        let ContentBlock::Text(t) = &m.content[0] else {
            panic!("not text")
        };
        assert_eq!(t.text, "");
        assert_eq!(t.citations, Some(vec![c1, c2]));

        let d = Delta::from_value(json!({"type":"citations_delta"}));
        assert_eq!(d, Delta::Unknown(json!({"type":"citations_delta"})));
        let mut acc = Accumulator::new();
        acc.push(start()).unwrap();
        acc.push(block(json!({"type":"text","text":""}))).unwrap();
        acc.push(delta(0, d)).unwrap();
        assert_eq!(acc.ignored_deltas(), 1);
    }

    #[test]
    fn error_event_returns_api_error() {
        let sse = SseEvent {
            event: "error".into(),
            data: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
                .into(),
        };
        let ev = StreamEvent::from_sse(&sse).unwrap();
        let mut acc = Accumulator::new();
        acc.push(start()).unwrap();
        let Err(Error::Api(e)) = acc.push(ev) else {
            panic!("expected API error")
        };
        assert_eq!(e.kind, ApiErrorKind::Overloaded);
    }

    #[test]
    fn missing_message_stop_is_incomplete() {
        let e = run(vec![start()]).unwrap_err();
        assert!(matches!(e, Error::Stream(s) if s == "incomplete stream"));
    }

    #[test]
    fn malformed_json_is_decode_error() {
        let sse = SseEvent {
            event: "x".into(),
            data: "{nope".into(),
        };
        assert!(matches!(
            StreamEvent::from_sse(&sse),
            Err(Error::Decode { .. })
        ));
    }
}
