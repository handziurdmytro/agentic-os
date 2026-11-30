//! Records real Messages API traffic as candidate fixtures for `crates/aos-llm/tests/fixtures/`.
//!
//! How to run (billed, owner only):
//!
//! ```text
//! AOS_LLM_LIVE=1 cargo run -p aos-llm --example record_fixtures -- --live [--out DIR]
//! ```
//!
//! Two independent switches must both be set: the `--live` argument and `AOS_LLM_LIVE=1`. Without
//! both, the program prints `live recording disabled: pass --live and set AOS_LLM_LIVE=1`, exits 0,
//! and neither reads `ANTHROPIC_API_KEY` nor touches the network.
//!
//! Cost: three billed calls on `claude-haiku-5-5` at effort low with `max_tokens` at most 256
//! (plain text, streamed text, streamed tool use), each preceded by a free count_tokens call, plus
//! one count_tokens recording; approximately < $0.01 in total.
//!
//! Spend cap: the recorder uses its own spend ledger, not `SpendLimit::from_env`: a hard cap of
//! $0.05 (`MicroUsd(50_000)`) and 10 requests per minute. Each billed call reserves its worst case
//! before it is sent and the raw methods keep that reservation, so the run stops with a spend
//! error before it could exceed $0.05.
//!
//! Output: raw response bodies only, never headers, passed through `MessagesClient::redact_key`
//! (the exact key value, any format) and then [`redact`] (token shapes). Files go to `--out`
//! (default `target/fixture-recordings/`); a `--out` path inside `tests/fixtures/` is refused. A
//! human reviews every file and copies the ones that are wanted into
//! `crates/aos-llm/tests/fixtures/` by hand; nothing here writes into the repository's fixtures.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use aos_core::{Effort, MicroUsd};
use aos_llm::messages::MessagesClient;
use aos_llm::transport::HttpClient;
use aos_llm::{
    ApiKey, ClientConfig, ContentBlock, GenerationConfig, Message, MessagesRequest, Model, Role,
    ThinkingMode, ToolDefinition,
};
use aos_model::{SpendLedger, SpendLimit};
use futures_util::StreamExt;
use serde_json::{Value, json};

type BoxError = Box<dyn Error>;

const LIVE_FLAG: &str = "--live";
const LIVE_ENV: &str = "AOS_LLM_LIVE";
const DISABLED_MESSAGE: &str = "live recording disabled: pass --live and set AOS_LLM_LIVE=1";
const DEFAULT_OUT: &str = "target/fixture-recordings";

/// The recorder's own hard limits ($0.05, 10 requests/minute), independent of the environment.
const RECORDER_LIMIT: SpendLimit = SpendLimit {
    cap: MicroUsd(50_000),
    max_requests_per_minute: 10,
};

/// Each entry is a token prefix and the fixed placeholder that replaces the whole token.
const REDACTIONS: [(&str, &str); 4] = [
    ("sk-ant-", "<api-key>"),
    ("req_", "req_REDACTED"),
    ("msg_", "msg_REDACTED"),
    ("toolu_", "toolu_REDACTED"),
];

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let live_flag = args.iter().any(|a| a == LIVE_FLAG);
    let live_env = std::env::var(LIVE_ENV).is_ok_and(|v| v == "1");
    if !(live_flag && live_env) {
        println!("{DISABLED_MESSAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("record_fixtures failed: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[String]) -> Result<(), BoxError> {
    let out = out_dir(args)?;
    std::fs::create_dir_all(&out)?;
    let ledger = Arc::new(SpendLedger::new(RECORDER_LIMIT));
    let client = MessagesClient::new(
        HttpClient::new(ClientConfig::default(), ApiKey::from_env()?)?,
        ledger,
    );

    let plain = request("Reply with the single word: pong", 64, Vec::new())?;
    let resp = client.create_raw(&plain).await?;
    write_json(&client, &out, "plain_text.json", &resp)?;

    let streamed = request("Reply with the single word: pong", 64, Vec::new())?;
    record_stream(&client, &streamed, &out.join("stream_text.sse")).await?;

    let tool = weather_tool()?;
    let tool_req = request(
        "What is the weather in Paris? Use the get_weather tool.",
        256,
        vec![tool],
    )?;
    record_stream(&client, &tool_req, &out.join("stream_tool_use.sse")).await?;

    let counted = client.count_tokens_raw(&plain).await?;
    write_json(&client, &out, "count_tokens.json", &counted)?;
    Ok(())
}

/// Sends `req` with `stream` on and writes the raw SSE bytes, decoded as UTF-8 and redacted.
async fn record_stream(
    client: &MessagesClient,
    req: &MessagesRequest,
    path: &Path,
) -> Result<(), BoxError> {
    let chunks = client.stream_raw(req).await?;
    let mut chunks = Box::pin(chunks);
    let mut raw = Vec::new();
    while let Some(chunk) = chunks.next().await {
        raw.extend_from_slice(&chunk?);
    }
    let text = String::from_utf8(raw)?;
    write_text(client, path, &text)
}

fn request(
    prompt: &str,
    max_tokens: u32,
    tools: Vec<ToolDefinition>,
) -> Result<MessagesRequest, BoxError> {
    let generation = GenerationConfig::new(&Model::Haiku55, Effort::Low, ThinkingMode::Default)?;
    let mut builder = MessagesRequest::builder(Model::Haiku55, max_tokens)
        .generation(generation)
        .message(Message {
            role: Role::User,
            content: vec![ContentBlock::text(prompt)],
        });
    for tool in tools {
        builder = builder.tool(tool);
    }
    Ok(builder.build()?)
}

fn weather_tool() -> Result<ToolDefinition, BoxError> {
    Ok(serde_json::from_value(json!({
        "name": "get_weather",
        "description": "Returns the current weather for a city.",
        "input_schema": {
            "type": "object",
            "properties": {"city": {"type": "string"}},
            "required": ["city"]
        }
    }))?)
}

fn out_dir(args: &[String]) -> Result<PathBuf, BoxError> {
    let Some(i) = args.iter().position(|a| a == "--out") else {
        return Ok(PathBuf::from(DEFAULT_OUT));
    };
    let dir = PathBuf::from(args.get(i + 1).ok_or("--out needs a directory")?);
    let parts: Vec<&str> = dir
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    if parts
        .windows(2)
        .any(|w| w[0] == "tests" && w[1] == "fixtures")
    {
        return Err(
            "refusing to write into tests/fixtures/; record into target/ and copy by hand".into(),
        );
    }
    Ok(dir)
}

fn write_json(
    client: &MessagesClient,
    dir: &Path,
    name: &str,
    value: &Value,
) -> Result<(), BoxError> {
    write_text(
        client,
        &dir.join(name),
        &serde_json::to_string_pretty(value)?,
    )
}

fn write_text(client: &MessagesClient, path: &Path, body: &str) -> Result<(), BoxError> {
    std::fs::write(path, redact(&client.redact_key(body)))?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Replaces `sk-ant-` key tokens and `req_`, `msg_`, `toolu_` ids with fixed placeholders, so the
/// same input always gives the same output. Invariant: the output has no key token and no id body
/// after those prefixes; text that is not a token is returned unchanged.
pub fn redact(text: &str) -> String {
    REDACTIONS
        .iter()
        .fold(text.to_owned(), |acc, (prefix, placeholder)| {
            replace_tokens(&acc, prefix, placeholder)
        })
}

/// Replaces every token that starts with `prefix` (and is not glued to a preceding alphanumeric)
/// by `placeholder`. A token is the prefix followed by one or more token characters.
fn replace_tokens(text: &str, prefix: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        let after = &tail[prefix.len()..];
        let body_len = after
            .find(|c: char| !is_token_char(c))
            .unwrap_or(after.len());
        let glued = head
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
        if glued || body_len == 0 {
            out.push_str(prefix);
        } else {
            out.push_str(placeholder);
        }
        rest = if glued || body_len == 0 {
            after
        } else {
            &after[body_len..]
        };
    }
    out.push_str(rest);
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

#[cfg(test)]
mod tests {
    use super::{RECORDER_LIMIT, redact, request, weather_tool};
    use aos_core::MicroUsd;
    use aos_llm::cost::{PricingMode, input_ceiling, worst_case};
    use aos_llm::messages::MessagesClient;
    use aos_llm::transport::HttpClient;
    use aos_llm::{ApiKey, ClientConfig};
    use aos_model::SpendLedger;
    use std::sync::Arc;

    #[test]
    fn recorder_calls_fit_the_cap() {
        assert_eq!(RECORDER_LIMIT.cap, MicroUsd(50_000));
        let plain = request("Reply with the single word: pong", 64, Vec::new()).unwrap();
        let tool = request("weather", 256, vec![weather_tool().unwrap()]).unwrap();
        let ceiling = input_ceiling(2_000);
        let total: u64 = [&plain, &plain, &tool]
            .iter()
            .map(|r| worst_case(r, ceiling, PricingMode::Standard).unwrap().0)
            .sum();
        assert!(total <= RECORDER_LIMIT.cap.0, "{total}");
    }

    #[test]
    fn redact_removes_unprefixed_key() {
        let key = ApiKey::from_lookup(|_| Some("plainkey-123ABC".into())).unwrap();
        let config = ClientConfig {
            base_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        let ledger = Arc::new(SpendLedger::new(RECORDER_LIMIT));
        let client = MessagesClient::new(HttpClient::new(config, key).unwrap(), ledger);
        let out = redact(&client.redact_key(r#"{"k":"plainkey-123ABC"}"#));
        assert!(!out.contains("plainkey-123ABC"), "{out}");
        assert!(out.contains("<api-key>"), "{out}");
    }

    #[test]
    fn redact_removes_api_key() {
        let input = "x-api-key: sk-ant-api03-Abc_def-123 and body";
        let out = redact(input);
        assert!(!out.contains("Abc_def"), "{out}");
        assert!(out.contains("<api-key>"), "{out}");
        assert!(out.ends_with(" and body"), "{out}");
    }

    #[test]
    fn redact_replaces_ids() {
        let input = r#"{"id":"msg_01XFDUDYJgAACzvnptvVoYEL","tool_use_id":"toolu_01A09q90qw90lq9","request_id":"req_011CUBxJ"}"#;
        let out = redact(input);
        assert!(!out.contains("01XFD"), "{out}");
        assert!(!out.contains("01A09"), "{out}");
        assert!(!out.contains("011CUBxJ"), "{out}");
        assert!(out.contains("msg_REDACTED"), "{out}");
        assert!(out.contains("toolu_REDACTED"), "{out}");
        assert!(out.contains("req_REDACTED"), "{out}");
        assert!(out.contains(r#""tool_use_id""#), "{out}");
    }

    #[test]
    fn redact_is_stable_and_idempotent() {
        let input = "msg_01AAA and sk-ant-api03-zzz";
        let once = redact(input);
        assert_eq!(once, redact(input));
        assert_eq!(once, redact(&once));
    }
}
