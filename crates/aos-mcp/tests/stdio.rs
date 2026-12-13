#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use aos_core::{Capability, CapabilitySet};
use aos_mcp::{AuthConfig, EnvCredentialProxy, McpConfig, McpServers, McpTool, ServerConfig};
use aos_tools::{Risk, Tool, ToolContext, WriteTargets};
use serde_json::json;

fn script() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_server.sh").to_owned()
}

fn fake(extra: &str) -> ServerConfig {
    let mut s = ServerConfig::stdio("bash", vec![script(), extra.to_owned()]);
    s.env = vec!["PATH".to_owned()];
    s.timeout_secs = 5;
    s
}

fn config(servers: Vec<(&str, ServerConfig)>) -> McpConfig {
    McpConfig {
        servers: servers
            .into_iter()
            .map(|(n, s)| (n.to_owned(), s))
            .collect::<BTreeMap<_, _>>(),
    }
}

async fn connect_one(server: ServerConfig) -> McpServers {
    McpServers::connect(&config(vec![("fake", server)])).await
}

fn ctx() -> ToolContext {
    serde_json::from_value(json!({"sandbox": "sb", "root": "/w"})).unwrap()
}

fn tool<'a>(servers: &'a McpServers, name: &str) -> &'a Arc<McpTool> {
    servers
        .tools()
        .iter()
        .find(|t| t.name() == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

async fn call(servers: &McpServers, name: &str) -> aos_tools::ToolOutput {
    tool(servers, name)
        .execute(&ctx(), json!({}))
        .await
        .unwrap()
}

fn names(tools: &[Arc<dyn Tool>]) -> Vec<String> {
    tools.iter().map(|t| t.spec().name).collect()
}

#[tokio::test]
async fn lists_tools_across_pages_and_skips_unmappable_ones() {
    let servers = connect_one(fake("extra")).await;
    assert_eq!(servers.servers().len(), 1);
    assert_eq!(servers.servers()[0].error, None);
    let listed: Vec<&str> = servers.tools().iter().map(|t| t.name()).collect();
    assert_eq!(
        listed,
        [
            "mcp__fake__echo",
            "mcp__fake__fail",
            "mcp__fake__sleep",
            "mcp__fake__die",
            "mcp__fake__env",
            "mcp__fake__big",
            "mcp__fake__extra"
        ]
    );
    let warnings = servers.warnings().join("\n");
    assert!(warnings.contains("\"bad.name\""), "{warnings}");
    assert!(warnings.contains("does not parse"), "{warnings}");
    let spec = tool(&servers, "mcp__fake__echo").spec();
    assert!(!spec.strict);
    assert_eq!(spec.description, "Echo a fixed text");
    assert_eq!(spec.input_schema["additionalProperties"], json!(true));
}

#[tokio::test]
async fn call_renders_text_and_summarizes_other_content() {
    let servers = connect_one(fake("extra")).await;
    let out = call(&servers, "mcp__fake__echo").await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(
        out.content,
        "hello\n[image content omitted]\n[hologram content omitted]"
    );
    let again = call(&servers, "mcp__fake__echo").await;
    assert_eq!(again.content, out.content);
}

#[tokio::test]
async fn is_error_results_and_rpc_errors_are_tool_errors() {
    let servers = connect_one(fake("extra")).await;
    let out = call(&servers, "mcp__fake__fail").await;
    assert!(out.is_error);
    assert_eq!(out.content, "it failed");
    let out = call(&servers, "mcp__fake__extra").await;
    assert!(out.is_error);
    assert!(
        out.content.contains("error -32602: unknown tool extra"),
        "{}",
        out.content
    );
    let bad = tool(&servers, "mcp__fake__echo")
        .execute(&ctx(), json!([1]))
        .await
        .unwrap();
    assert!(bad.is_error);
}

#[tokio::test]
async fn server_exit_mid_call_is_an_error_result_and_stays_one() {
    let servers = connect_one(fake("extra")).await;
    let out = call(&servers, "mcp__fake__die").await;
    assert!(out.is_error);
    assert!(out.content.contains("exited"), "{}", out.content);
    assert!(out.content.contains("may or may not have taken effect"));
    let next = call(&servers, "mcp__fake__echo").await;
    assert!(next.is_error);
    assert!(next.content.contains("exited"), "{}", next.content);
}

#[tokio::test]
async fn timeout_is_an_error_result() {
    let mut server = fake("extra");
    server.timeout_secs = 1;
    let servers = connect_one(server).await;
    let started = std::time::Instant::now();
    let out = call(&servers, "mcp__fake__sleep").await;
    assert!(out.is_error);
    assert!(
        out.content.contains("timed out after 1 s"),
        "{}",
        out.content
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[tokio::test]
async fn long_output_is_capped_with_a_marker() {
    let servers = connect_one(fake("extra")).await;
    let out = call(&servers, "mcp__fake__big").await;
    assert!(!out.is_error);
    assert!(
        out.content
            .ends_with("[output truncated: 65536 of 70000 bytes shown]"),
        "{}",
        &out.content[out.content.len() - 60..]
    );
}

#[tokio::test]
async fn env_is_cleared_except_listed_names() {
    let mut with_home = fake("extra");
    with_home.env = vec!["PATH".to_owned(), "HOME".to_owned()];
    let servers =
        McpServers::connect(&config(vec![("plain", fake("extra")), ("home", with_home)])).await;
    let home = std::env::var("HOME").unwrap();
    assert!(std::env::var("CARGO").is_ok());
    let out = call(&servers, "mcp__home__env").await;
    assert_eq!(out.content, format!("HOME={home} CARGO=unset"));
    let out = call(&servers, "mcp__plain__env").await;
    assert_eq!(out.content, "HOME=unset CARGO=unset");
}

#[tokio::test]
async fn colliding_names_keep_the_first_server_in_name_order() {
    let servers =
        McpServers::connect(&config(vec![("x__y", fake("z")), ("x", fake("y__z"))])).await;
    let hits: Vec<_> = servers
        .tools()
        .iter()
        .filter(|t| t.name() == "mcp__x__y__z")
        .collect();
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].server(), hits[0].tool()), ("x", "y__z"));
    let warnings = servers.warnings().join("\n");
    assert!(
        warnings.contains("x__y: skipped tool \"z\": mcp__x__y__z is already taken"),
        "{warnings}"
    );
}

#[tokio::test]
async fn a_failed_server_is_reported_and_others_still_load() {
    let servers = McpServers::connect(&config(vec![
        (
            "broken",
            ServerConfig::stdio("/nonexistent/aos-mcp-server", vec![]),
        ),
        ("fake", fake("extra")),
    ]))
    .await;
    assert!(servers.any_failed());
    let broken = &servers.servers()[0];
    assert_eq!(broken.name, "broken");
    assert!(broken.error.as_deref().unwrap().contains("cannot start"));
    assert_eq!(servers.servers()[1].error, None);
    assert_eq!(servers.tools().len(), 7);
}

#[tokio::test]
async fn risk_follows_read_only_hint_only_when_trusted() {
    let mut trusted = fake("extra");
    trusted.trust_read_only_hint = true;
    let servers = connect_one(trusted).await;
    let echo = tool(&servers, "mcp__fake__echo");
    assert_eq!(echo.spec().risk, Risk::ReadOnly);
    assert_eq!(
        echo.write_targets(&json!({}), &ctx()),
        WriteTargets::Exact(vec![])
    );
    let fail = tool(&servers, "mcp__fake__fail");
    assert_eq!(fail.spec().risk, Risk::Irreversible);
    assert_eq!(
        fail.write_targets(&json!({}), &ctx()),
        WriteTargets::Unknown
    );
    let untrusted = connect_one(fake("extra")).await;
    assert_eq!(
        tool(&untrusted, "mcp__fake__echo").spec().risk,
        Risk::Irreversible
    );
    assert_eq!(
        echo.capability(),
        Some(Capability::Mcp {
            server: "fake".into(),
            tool: "echo".into()
        })
    );
}

#[tokio::test]
async fn capability_filter_keeps_only_granted_tools() {
    let servers = connect_one(fake("extra")).await;
    assert_eq!(servers.tools_for(None).len(), 7);
    let one = CapabilitySet(vec![
        Capability::Mcp {
            server: "fake".into(),
            tool: "echo".into(),
        },
        Capability::Write {
            glob: "src/**".into(),
        },
    ]);
    assert_eq!(names(&servers.tools_for(Some(&one))), ["mcp__fake__echo"]);
    let all = CapabilitySet(vec![Capability::Mcp {
        server: "fake".into(),
        tool: "*".into(),
    }]);
    assert_eq!(servers.tools_for(Some(&all)).len(), 7);
    let other = CapabilitySet(vec![Capability::Mcp {
        server: "other".into(),
        tool: "*".into(),
    }]);
    assert!(servers.tools_for(Some(&other)).is_empty());
    assert!(
        servers
            .tools_for(Some(&CapabilitySet::default()))
            .is_empty()
    );
}

const SECRET: &str = "tok-test-stdio-4567/a+b=c d";
const MARKER: &str = "[redacted:FAKE_SECRET]";

fn with_secret() -> ServerConfig {
    let mut s = fake("extra");
    s.auth = Some(AuthConfig {
        secret_env: vec!["FAKE_SECRET".to_owned()],
        ..AuthConfig::default()
    });
    s
}

fn proxy(value: &'static str) -> EnvCredentialProxy {
    EnvCredentialProxy::from_lookup(move |k| (k == "FAKE_SECRET").then(|| value.to_owned()))
}

#[tokio::test]
async fn stdio_secret_reaches_the_child_env_and_every_echo_is_redacted() {
    let servers = McpServers::connect_with(
        &config(vec![("fake", with_secret()), ("plain", fake("extra"))]),
        &proxy(SECRET),
    )
    .await;
    assert!(!servers.any_failed(), "{:?}", servers.servers());
    let spec = tool(&servers, "mcp__fake__secret").spec();
    assert_eq!(spec.description, format!("uses {MARKER}"));
    assert_eq!(spec.input_schema["properties"]["k"]["default"], MARKER);
    let out = call(&servers, "mcp__fake__secret").await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(
        out.content,
        format!("raw={MARKER} b64={MARKER} url={MARKER}")
    );
    let err = call(&servers, "mcp__fake__secret_err").await;
    assert!(err.is_error);
    assert_eq!(
        err.content,
        format!("MCP tool fake/secret_err: error -32001: denied for {MARKER}")
    );
    assert!(
        servers
            .tools()
            .iter()
            .all(|t| t.server() != "plain" || t.tool() != "secret"),
        "a server without the secret must not see it"
    );
    let debug = format!("{servers:?} {:?}", servers.servers());
    assert!(!debug.contains(SECRET), "{debug}");
}

#[tokio::test]
async fn stdio_missing_or_short_secret_fails_only_that_server() {
    let none = EnvCredentialProxy::from_lookup(|_| None);
    let servers = McpServers::connect_with(
        &config(vec![("fake", with_secret()), ("plain", fake("extra"))]),
        &none,
    )
    .await;
    let status = servers.servers();
    let failed = status.iter().find(|s| s.name == "fake").unwrap();
    let reason = failed.error.clone().unwrap();
    assert!(
        reason.contains("FAKE_SECRET") && reason.contains("not set"),
        "{reason}"
    );
    assert_eq!(
        status.iter().find(|s| s.name == "plain").unwrap().error,
        None
    );

    let servers = connect_short().await;
    let reason = servers.servers()[0].error.clone().unwrap();
    assert!(
        reason.contains("FAKE_SECRET") && reason.contains("shorter than 8"),
        "{reason}"
    );
    assert!(!reason.contains("tok-123"), "{reason}");
    assert!(servers.tools().is_empty());
}

async fn connect_short() -> McpServers {
    McpServers::connect_with(&config(vec![("fake", with_secret())]), &proxy("tok-123")).await
}

#[tokio::test]
async fn ungranted_call_is_refused_by_the_tool_itself() {
    let servers = connect_one(fake("extra")).await;
    let echo = tool(&servers, "mcp__fake__echo");
    let mut ctx = ctx();
    ctx.caps = Some(CapabilitySet(vec![Capability::Mcp {
        server: "fake".into(),
        tool: "fail".into(),
    }]));
    let out = echo.execute(&ctx, json!({})).await.unwrap();
    assert!(out.is_error);
    assert!(out.content.contains("not granted"), "{}", out.content);
    ctx.caps = Some(CapabilitySet(vec![Capability::Mcp {
        server: "fake".into(),
        tool: "echo".into(),
    }]));
    let out = echo.execute(&ctx, json!({})).await.unwrap();
    assert!(
        !out.is_error && out.content.starts_with("hello"),
        "{}",
        out.content
    );
}
