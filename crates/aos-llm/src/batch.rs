use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aos_core::MicroUsd;
use aos_model::{SpendError, SpendLedger};
use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cost::{self, PricingMode};
use crate::messages::count_input_tokens;
use crate::transport::HttpClient;
use crate::types::request::MessagesRequest;
use crate::types::response::MessageResponse;
use crate::{Error, Result};

const BATCHES_PATH: &str = "/v1/messages/batches";

/// `validate_requests` rejects a `custom_id` not matching `^[a-zA-Z0-9_-]{1,64}$` (test: src/batch.rs::tests::invalid_custom_id_rejected).
/// It rejects a set `params.stream` (test: src/batch.rs::tests::duplicate_custom_id_rejected_before_send).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchRequest {
    pub custom_id: String,
    pub params: MessagesRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProcessingStatus {
    InProgress,
    Canceling,
    Ended,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestCounts {
    #[serde(default)]
    pub processing: u64,
    #[serde(default)]
    pub succeeded: u64,
    #[serde(default)]
    pub errored: u64,
    #[serde(default)]
    pub canceled: u64,
    #[serde(default)]
    pub expired: u64,
}

/// `results_url` is informational and never requested; results are fetched from the configured base URL (test: tests/batch.rs::results_path_ignores_results_url_host).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageBatch {
    pub id: String,
    pub processing_status: ProcessingStatus,
    pub request_counts: RequestCounts,
    #[serde(default)]
    pub results_url: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// Lines come in arbitrary order; match them by `custom_id` (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchResultLine {
    pub custom_id: String,
    pub result: BatchResult,
}

/// A result with an unrecognized `type` is kept whole in `Unknown` (test: src/batch.rs::tests::result_variants_and_unknown).
/// A missing `type` does the same (unchecked).
/// A `succeeded` result without a decodable `message` is a deserialization error, not `Unknown` (unchecked).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)]
pub enum BatchResult {
    Succeeded { message: MessageResponse },
    Errored { error: Value },
    Canceled,
    Expired,
    Unknown(Value),
}

impl Serialize for BatchResult {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let v = match self {
            Self::Succeeded { message } => json!({
                "type": "succeeded",
                "message": serde_json::to_value(message).map_err(serde::ser::Error::custom)?,
            }),
            Self::Errored { error } => json!({"type": "errored", "error": error}),
            Self::Canceled => json!({"type": "canceled"}),
            Self::Expired => json!({"type": "expired"}),
            Self::Unknown(v) => v.clone(),
        };
        v.serialize(s)
    }
}

impl<'de> Deserialize<'de> for BatchResult {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut v = Value::deserialize(d)?;
        let ty = v.get("type").and_then(Value::as_str).map(str::to_owned);
        Ok(match ty.as_deref() {
            Some("succeeded") => {
                let m = v
                    .get_mut("message")
                    .map(Value::take)
                    .ok_or_else(|| D::Error::missing_field("message"))?;
                Self::Succeeded {
                    message: serde_json::from_value(m).map_err(D::Error::custom)?,
                }
            }
            Some("errored") => Self::Errored {
                error: v.get_mut("error").map(Value::take).unwrap_or(Value::Null),
            },
            Some("canceled") => Self::Canceled,
            Some("expired") => Self::Expired,
            _ => Self::Unknown(v),
        })
    }
}

/// Every request goes to the base URL of the transport (test: tests/batch.rs::create_posts_requests_with_custom_ids, tests/batch.rs::results_path_ignores_results_url_host).
/// Every batch id is checked before it is put in a URL path (test: tests/batch.rs::invalid_batch_id_sends_nothing).
/// `http` is private so no caller can skip `validate_requests`; the doctest below pins it.
///
/// ```compile_fail,E0616
/// fn f(c: &aos_llm::batch::BatchClient) {
///     let _ = &c.http;
/// }
/// ```
#[derive(Debug)]
pub struct BatchClient {
    http: HttpClient,
    ledger: Arc<SpendLedger>,
}

impl BatchClient {
    pub fn new(http: HttpClient, ledger: Arc<SpendLedger>) -> Self {
        Self { http, ledger }
    }

    /// Runs `validate_requests` before any I/O; a batch that fails it sends nothing (test: tests/batch.rs::create_posts_requests_with_custom_ids).
    /// Fails with no I/O when the sum of the output-only worst cases (batch price) exceeds the ledger's headroom (test: tests/batch.rs::over_cap_batch_sends_nothing).
    /// Otherwise counts the input of each request, free, and reserves the sum of the worst cases before the POST (test: tests/batch.rs::over_cap_batch_after_count_sends_no_batch, tests/batch.rs::batch_reserves_sum_of_worst_cases).
    /// Counting is sequential and the sum is reserved in one call (unchecked).
    /// The reservation is never settled, so it stays charged in full (test: tests/batch.rs::batch_reserves_sum_of_worst_cases).
    pub async fn create(&self, requests: &[BatchRequest]) -> Result<MessageBatch> {
        let betas = validate_requests(requests)?;
        let mut output_only = 0u64;
        for r in requests {
            let w = cost::worst_case(&r.params, 0, PricingMode::Batch)?;
            output_only = output_only.saturating_add(w.0);
        }
        if output_only > self.ledger.remaining().0 {
            return Err(SpendError::BudgetExceeded {
                cap: self.ledger.limit().cap,
                spent: self.ledger.charged(),
                requested: MicroUsd(output_only),
            }
            .into());
        }
        let mut total = 0u64;
        for r in requests {
            let counted = count_input_tokens(&self.http, &r.params).await?;
            let w = cost::worst_case(&r.params, cost::input_ceiling(counted), PricingMode::Batch)?;
            total = total.saturating_add(w.0);
        }
        let _reservation = self.ledger.reserve(MicroUsd(total))?;
        let betas: Vec<&str> = betas.iter().map(String::as_str).collect();
        self.http
            .post_json(BATCHES_PATH, &json!({ "requests": requests }), &betas)
            .await
    }

    pub async fn retrieve(&self, id: &str) -> Result<MessageBatch> {
        check_batch_id(id)?;
        self.http
            .get_json(&format!("{BATCHES_PATH}/{id}"), &[])
            .await
    }

    /// The path is built from the configured base URL, never `results_url` (test: tests/batch.rs::results_path_ignores_results_url_host).
    pub async fn results(
        &self,
        id: &str,
    ) -> Result<impl Stream<Item = Result<BatchResultLine>> + use<>> {
        check_batch_id(id)?;
        let bytes = self
            .http
            .get_stream(&format!("{BATCHES_PATH}/{id}/results"), &[])
            .await?;
        Ok(jsonl_results(bytes))
    }

    /// A repeated `custom_id` is `Error::Stream` (test: tests/batch.rs::results_by_custom_id_rejects_duplicate).
    pub async fn results_by_custom_id(&self, id: &str) -> Result<HashMap<String, BatchResult>> {
        let mut lines = Box::pin(self.results(id).await?);
        let mut out = HashMap::new();
        while let Some(line) = lines.next().await {
            let line = line?;
            if out.contains_key(&line.custom_id) {
                return Err(Error::Stream(format!(
                    "duplicate custom_id `{}` in batch results",
                    line.custom_id
                )));
            }
            out.insert(line.custom_id, line.result);
        }
        Ok(out)
    }
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::InvalidRequest(msg.into())
}

fn is_valid_custom_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn check_batch_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid("batch id must be non-empty [a-zA-Z0-9_-]"));
    }
    Ok(())
}

/// Returns the union of the required beta headers, deduplicated (test: tests/batch.rs::create_sends_union_of_required_betas) and sorted (unchecked).
fn validate_requests(requests: &[BatchRequest]) -> Result<Vec<String>> {
    if requests.is_empty() {
        return Err(invalid("a batch needs at least one request"));
    }
    let mut seen = HashSet::new();
    let mut betas: Vec<String> = Vec::new();
    for r in requests {
        if !is_valid_custom_id(&r.custom_id) {
            return Err(invalid("custom_id must match ^[a-zA-Z0-9_-]{1,64}$"));
        }
        if !seen.insert(r.custom_id.as_str()) {
            return Err(invalid(format!("duplicate custom_id `{}`", r.custom_id)));
        }
        if r.params.stream.is_some() {
            return Err(invalid(format!(
                "request `{}`: stream must be unset in a batch",
                r.custom_id
            )));
        }
        r.params.validate()?;
        betas.extend(r.params.required_betas().into_iter().map(str::to_owned));
    }
    betas.sort_unstable();
    betas.dedup();
    Ok(betas)
}

struct JsonlState<S> {
    src: std::pin::Pin<Box<S>>,
    buf: Vec<u8>,
    eof: bool,
    failed: bool,
}

/// Next complete line (without `\n`), or the unterminated tail once the source has ended.
fn take_line(buf: &mut Vec<u8>, eof: bool) -> Option<Vec<u8>> {
    if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
        let mut line: Vec<u8> = buf.drain(..=pos).collect();
        line.pop();
        return Some(line);
    }
    (eof && !buf.is_empty()).then(|| std::mem::take(buf))
}

fn parse_line(line: &[u8]) -> Result<Option<BatchResultLine>> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(line)
        .map(Some)
        .map_err(|e| Error::decode("batch result line", &e))
}

/// Handles lines split across chunks (test: src/batch.rs::tests::jsonl_line_split_across_chunks), CRLF, blank lines and a final line without newline (test: src/batch.rs::tests::jsonl_crlf_and_final_line_without_newline).
/// A malformed line yields `Error::Decode` without the line's text (test: src/batch.rs::tests::jsonl_crlf_and_final_line_without_newline).
/// After the first error the stream ends (unchecked).
fn jsonl_results<S>(bytes: S) -> impl Stream<Item = Result<BatchResultLine>> + use<S>
where
    S: Stream<Item = Result<Bytes>>,
{
    let state = JsonlState {
        src: Box::pin(bytes),
        buf: Vec::new(),
        eof: false,
        failed: false,
    };
    stream::unfold(state, |mut st| async move {
        loop {
            if st.failed {
                return None;
            }
            if let Some(line) = take_line(&mut st.buf, st.eof) {
                match parse_line(&line) {
                    Ok(Some(l)) => return Some((Ok(l), st)),
                    Ok(None) => continue,
                    Err(e) => {
                        st.failed = true;
                        return Some((Err(e), st));
                    }
                }
            }
            if st.eof {
                return None;
            }
            match st.src.next().await {
                Some(Ok(b)) => st.buf.extend_from_slice(&b),
                Some(Err(e)) => {
                    st.failed = true;
                    return Some((Err(e), st));
                }
                None => st.eof = true,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;
    use crate::types::content::{ContentBlock, Message, Role};
    use futures_util::TryStreamExt;

    const RESULTS: &str = include_str!("../tests/fixtures/batch/results.jsonl");

    fn chunks(parts: &[&[u8]]) -> impl Stream<Item = Result<Bytes>> + use<> {
        let v: Vec<Result<Bytes>> = parts
            .iter()
            .map(|p| Ok(Bytes::copy_from_slice(p)))
            .collect();
        stream::iter(v)
    }

    async fn collect(parts: &[&[u8]]) -> Result<Vec<BatchResultLine>> {
        jsonl_results(chunks(parts)).try_collect().await
    }

    fn req(id: &str) -> BatchRequest {
        let params = MessagesRequest::builder(Model::Haiku55, 64)
            .message(Message {
                role: Role::User,
                content: vec![ContentBlock::text("hi")],
            })
            .build()
            .unwrap();
        BatchRequest {
            custom_id: id.to_owned(),
            params,
        }
    }

    #[tokio::test]
    async fn jsonl_line_split_across_chunks() {
        let bytes = RESULTS.as_bytes();
        let a = collect(&[&bytes[..37], &bytes[37..300], &bytes[300..]])
            .await
            .unwrap();
        let b = collect(&[bytes]).await.unwrap();
        assert_eq!(a.len(), 4);
        assert_eq!(a, b);
        let one_byte: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(collect(&one_byte).await.unwrap(), b);
    }

    #[tokio::test]
    async fn jsonl_crlf_and_final_line_without_newline() {
        let l1 = r#"{"custom_id":"a","result":{"type":"canceled"}}"#;
        let l2 = r#"{"custom_id":"b","result":{"type":"expired"}}"#;
        let text = format!("{l1}\r\n\r\n   \n{l2}");
        let got = collect(&[text.as_bytes()]).await.unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].result, BatchResult::Canceled);
        assert_eq!(got[1].custom_id, "b");
        assert_eq!(got[1].result, BatchResult::Expired);

        let err = collect(&[b"{\"custom_id\":\"SECRET\" nope}\n"])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Decode { .. }), "{err:?}");
        assert!(!format!("{err:?}").contains("SECRET"));
    }

    #[tokio::test]
    async fn result_variants_and_unknown() {
        let got = collect(&[RESULTS.as_bytes()]).await.unwrap();
        let by: HashMap<_, _> = got.into_iter().map(|l| (l.custom_id, l.result)).collect();
        assert!(
            matches!(&by["req-b"], BatchResult::Succeeded { message } if message.id == "msg_01B")
        );
        assert!(matches!(&by["req-c"], BatchResult::Succeeded { .. }));
        match &by["req-a"] {
            BatchResult::Errored { error } => {
                assert_eq!(error["error"]["type"], "invalid_request_error");
            }
            other => panic!("{other:?}"),
        }
        match &by["req-d"] {
            BatchResult::Unknown(v) => assert_eq!(v["type"], "teleported"),
            other => panic!("{other:?}"),
        }
        for r in by.values() {
            let back: BatchResult =
                serde_json::from_value(serde_json::to_value(r).unwrap()).unwrap();
            assert_eq!(&back, r);
        }
    }

    #[test]
    fn unknown_processing_status() {
        let b: MessageBatch =
            serde_json::from_str(include_str!("../tests/fixtures/batch/ended.json")).unwrap();
        assert_eq!(b.processing_status, ProcessingStatus::Ended);
        assert_eq!(b.request_counts.succeeded, 2);
        let b: MessageBatch = serde_json::from_str(
            r#"{"id":"x","processing_status":"reticulating","request_counts":{}}"#,
        )
        .unwrap();
        assert_eq!(b.processing_status, ProcessingStatus::Unknown);
    }

    #[test]
    fn duplicate_custom_id_rejected_before_send() {
        let err = validate_requests(&[req("a"), req("b"), req("a")]).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
        assert!(validate_requests(&[]).is_err());
        let mut streaming = req("s");
        streaming.params.stream = Some(true);
        assert!(validate_requests(&[streaming]).is_err());
        assert!(validate_requests(&[req("a"), req("b")]).unwrap().is_empty());
    }

    #[test]
    fn invalid_custom_id_rejected() {
        for bad in ["", "has space", "dot.dot", "slash/", "é", &"x".repeat(65)] {
            assert!(
                matches!(
                    validate_requests(&[req(bad)]),
                    Err(Error::InvalidRequest(_))
                ),
                "{bad:?}"
            );
        }
        for good in ["a", "A-z_9", &"x".repeat(64)] {
            assert!(validate_requests(&[req(good)]).is_ok(), "{good:?}");
        }
        assert!(check_batch_id("../x").is_err());
    }

    #[test]
    fn check_batch_id_rejects_path_characters() {
        for bad in ["", "../x", "a/b", "a?b", "a#b", "a%2Fb", "a b", "é"] {
            assert!(
                matches!(check_batch_id(bad), Err(Error::InvalidRequest(_))),
                "{bad:?}"
            );
        }
        assert!(check_batch_id("msgbatch_01ABC-x").is_ok());
    }
}
