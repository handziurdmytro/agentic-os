#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::Path;

use aos_core::ProviderId;
use aos_kb::{DirKb, KbRoot, parse_entry};
use aos_model::decide::FakeDecider;
use aos_model::fake::FakeProvider;
use aos_model::{ChatResponse, Decision, ModelCapabilities, Usage};

use super::*;

fn pid() -> ProviderId {
    ProviderId::new("fake").unwrap()
}

fn caps() -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output: 64_000,
        tool_use: true,
        effort: true,
        prompt_cache: true,
        advisor: false,
        structured_output: true,
        exact_token_count: false,
    }
}

fn fake() -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(pid(), 0).with_model(DEFAULT_MODEL, caps()))
}

fn answer(text: &str, cost: u64) -> aos_model::Result<ChatResponse> {
    Ok(ChatResponse {
        model: ModelRef::new(pid(), DEFAULT_MODEL).unwrap(),
        parts: vec![Part::Text { text: text.into() }],
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        cost: Cost::Priced(MicroUsd(cost)),
    })
}

fn lesson_json(title: &str, update_of: Option<&str>) -> Value {
    json!({
        "title": title,
        "symptom": "cargo clippy fails on a fresh checkout",
        "cause": "the crate denies warnings in the workspace lints",
        "fix": "run cargo clippy --all-targets -- -D warnings before verify",
        "tags": ["Clippy", "lint rules"],
        "update_of": update_of
    })
}

fn lessons(items: Vec<Value>) -> String {
    json!({ "lessons": items }).to_string()
}

fn input() -> LessonInput {
    LessonInput {
        request: "req-7".into(),
        text: "add a parser".into(),
        nodes: vec![NodeNote {
            id: "parse".into(),
            title: "Parse the config".into(),
            kind: "parser".into(),
            attempts: vec![
                AttemptNote {
                    session: "req-7-parse-1".into(),
                    model: "claude-haiku-5-5".into(),
                    tier: Some(Tier::Haiku),
                    effort: Some(Effort::Low),
                    passed: false,
                    reason: "$ cargo clippy (failed)\nerror: unused variable".into(),
                },
                AttemptNote {
                    session: "req-7-parse-2".into(),
                    model: "claude-sonnet-5-5".into(),
                    tier: Some(Tier::Sonnet),
                    effort: Some(Effort::Low),
                    passed: true,
                    reason: String::new(),
                },
            ],
        }],
    }
}

fn kb(dir: &Path) -> Arc<DirKb> {
    Arc::new(
        DirKb::open(vec![KbRoot {
            path: dir.to_path_buf(),
            writable: true,
        }])
        .unwrap(),
    )
}

fn librarian(f: &Arc<FakeProvider>, kb: Arc<DirKb>) -> LlmLibrarian {
    LlmLibrarian::new(f.clone(), kb)
        .unwrap()
        .with_today("2026-12-13")
}

fn prompt_of(f: &FakeProvider, i: usize) -> String {
    let Part::Text { text } = &f.requests()[i].messages[0].parts[0] else {
        panic!("expected text");
    };
    text.clone()
}

#[test]
fn schema_is_closed_and_requires_every_field() {
    let s = lessons_schema();
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(s["required"], json!(["lessons"]));
    let item = &s["properties"]["lessons"]["items"];
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(
        item["required"],
        json!(["title", "symptom", "cause", "fix", "tags", "update_of"])
    );
    assert_eq!(
        item["properties"]["update_of"]["anyOf"],
        json!([{"type": "string"}, {"type": "null"}])
    );
}

#[test]
fn parse_keeps_two_lessons_and_counts_the_rest_as_dropped() {
    let text = format!(
        "```json\n{}\n```",
        lessons(vec![
            lesson_json("One", None),
            lesson_json("", None),
            lesson_json("Two", Some(" x ")),
            lesson_json("Three", None),
        ])
    );
    let (kept, dropped) = parse_lessons(&text).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(dropped, 2);
    assert_eq!(kept[1].update_of.as_deref(), Some("x"));
    assert_eq!(kept[0].tags, ["clippy", "lint-rules"]);
    assert!(parse_lessons("{\"lessons\": []}").unwrap().0.is_empty());
    assert!(matches!(parse_lessons("not json"), Err(Error::Output(_))));
}

#[test]
fn slug_is_kebab_case_and_capped() {
    assert_eq!(slug("Cargo fmt: run it FIRST!"), "cargo-fmt-run-it-first");
    assert_eq!(slug("***"), "lesson");
    let long = slug(&"word ".repeat(40));
    assert!(
        long.len() <= MAX_SLUG_CHARS && !long.ends_with('-'),
        "{long}"
    );
}

#[test]
fn civil_date_matches_known_days() {
    assert_eq!(civil_date(0), (1970, 1, 1));
    assert_eq!(civil_date(11_017), (2000, 3, 1));
    assert_eq!(civil_date(19_723), (2024, 1, 1));
    assert_eq!(today_utc().len(), 10);
}

#[test]
fn rendered_gotcha_parses_and_seen_again_respects_the_line_limit() {
    let (kept, _) = parse_lessons(&lessons(vec![lesson_json("Clippy denies", None)])).unwrap();
    let md = gotcha(
        "clippy-denies",
        &kept[0],
        vec!["clippy".into()],
        vec!["req-1".into()],
        "2026-12-13",
    );
    let path = Path::new("/kb/gotchas/clippy-denies.md");
    let entry = parse_entry(path, &md).unwrap();
    assert_eq!(entry.frontmatter.confidence, "inferred");
    assert_eq!(entry.frontmatter.last_verified, "2026-12-13@0000000");
    assert!(entry.body.contains("**Fix:** run cargo clippy"));
    let again = seen_again(&entry, "req-2", "2026-12-14").unwrap();
    let updated = parse_entry(path, &again).unwrap();
    assert!(
        updated
            .body
            .contains("**Seen again:** 2026-12-14, request req-2.")
    );
    assert_eq!(updated.frontmatter.last_verified, "2026-12-14@0000000");
    let mut full = entry.clone();
    full.body = "x\n".repeat(25);
    assert!(seen_again(&full, "req-3", "2026-12-14").is_none());
}

#[tokio::test]
async fn lesson_is_written_to_the_writable_root_and_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let base = kb(dir.path());
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json("Clippy denies warnings", None)]),
        40,
    ));
    let report = librarian(&f, base.clone())
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.error, None);
    assert_eq!(report.written, ["clippy-denies-warnings"]);
    assert_eq!(report.cost, MicroUsd(40));
    let file = dir.path().join("gotchas/clippy-denies-warnings.md");
    let entry = parse_entry(&file, &std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(entry.frontmatter.tags, ["clippy", "lint-rules", "parser"]);
    assert_eq!(
        entry.frontmatter.sources,
        ["req-7", "req-7-parse-1", "req-7-parse-2"]
    );
    let hits = base.search_hits("clippy warnings", 3).unwrap();
    assert_eq!(hits[0].id, "clippy-denies-warnings");
    let prompt = prompt_of(&f, 0);
    assert!(
        prompt.contains("attempt 1: tier haiku, effort low, FAILED"),
        "{prompt}"
    );
    assert!(prompt.contains("| error: unused variable"), "{prompt}");
    assert!(
        prompt.contains("attempt 2: tier sonnet, effort low, passed"),
        "{prompt}"
    );
    assert_eq!(f.requests()[0].output_schema, Some(lessons_schema()));
}

#[tokio::test]
async fn a_clashing_slug_gets_a_numeric_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let base = kb(dir.path());
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json("Clippy denies", None)]),
        0,
    ));
    librarian(&f, base.clone())
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    let mut other = lesson_json("Clippy-denies", None);
    other["fix"] = json!("something else entirely");
    f.push(answer(&lessons(vec![other]), 0));
    let report = librarian(&f, base)
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.written, ["clippy-denies-2"]);
}

fn duplicate_decider(yes: bool, cost: u64) -> Arc<FakeDecider> {
    Arc::new(FakeDecider::new("jev:test", move |q| {
        Ok(Decision {
            question: q.name.clone(),
            value: DecisionValue::Yes(yes),
            probability: 0.9,
            probabilities: BTreeMap::new(),
            backend: "jev:test".into(),
            cost: MicroUsd(cost),
        })
    }))
}

async fn seeded(dir: &Path) -> Arc<DirKb> {
    let base = kb(dir);
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json("Clippy denies warnings", None)]),
        0,
    ));
    librarian(&f, base.clone())
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    base
}

#[tokio::test]
async fn decider_duplicate_drops_the_lesson_and_counts_its_cost() {
    let dir = tempfile::tempdir().unwrap();
    let base = seeded(dir.path()).await;
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json("Workspace lints reject warnings", None)]),
        30,
    ));
    let decider = duplicate_decider(true, 5);
    let report = librarian(&f, base.clone())
        .with_decider(Some(decider.clone()))
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.written, Vec::<String>::new());
    assert_eq!(report.dropped, 1);
    assert_eq!(report.cost, MicroUsd(35));
    let q = &decider.questions()[0];
    assert_eq!(q.name, DUPLICATE_QUESTION);
    assert!(
        q.prompt
            .starts_with("Does existing entry clippy-denies-warnings ("),
        "{}",
        q.prompt
    );
    assert_eq!(base.list_entries().len(), 1);
}

#[tokio::test]
async fn decider_saying_new_writes_the_lesson() {
    let dir = tempfile::tempdir().unwrap();
    let base = seeded(dir.path()).await;
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json("Workspace lints reject warnings", None)]),
        0,
    ));
    let report = librarian(&f, base)
        .with_decider(Some(duplicate_decider(false, 0)))
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.written, ["workspace-lints-reject-warnings"]);
}

#[tokio::test]
async fn update_of_a_duplicate_appends_seen_again() {
    let dir = tempfile::tempdir().unwrap();
    let base = seeded(dir.path()).await;
    let f = fake();
    f.push(answer(
        &lessons(vec![lesson_json(
            "Workspace lints reject warnings",
            Some("clippy-denies-warnings"),
        )]),
        0,
    ));
    let mut next = input();
    next.request = "req-8".into();
    let report = librarian(&f, base.clone())
        .with_decider(Some(duplicate_decider(true, 0)))
        .with_today("2026-12-20")
        .record(next, MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.updated, ["clippy-denies-warnings"]);
    assert_eq!(report.dropped, 0);
    let text =
        std::fs::read_to_string(dir.path().join("gotchas/clippy-denies-warnings.md")).unwrap();
    assert!(
        text.contains("**Seen again:** 2026-12-20, request req-8."),
        "{text}"
    );
    assert!(text.contains("last_verified: 2026-12-20@0000000"), "{text}");
    assert_eq!(base.list_entries().len(), 1);
}

#[tokio::test]
async fn without_a_decider_only_an_exact_title_is_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let base = seeded(dir.path()).await;
    let f = fake();
    f.push(answer(
        &lessons(vec![
            lesson_json("clippy denies WARNINGS", None),
            lesson_json("Workspace lints reject warnings", None),
        ]),
        0,
    ));
    let report = librarian(&f, base)
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert_eq!(report.dropped, 1);
    assert_eq!(report.written, ["workspace-lints-reject-warnings"]);
}

#[tokio::test]
async fn malformed_output_is_an_error_in_the_report_with_its_cost() {
    let dir = tempfile::tempdir().unwrap();
    let f = fake();
    f.push(answer("I think the lesson is...", 25));
    let report = librarian(&f, kb(dir.path()))
        .record(input(), MicroUsd(1_000_000))
        .await
        .unwrap();
    assert!(
        report
            .error
            .as_deref()
            .unwrap()
            .contains("not valid lessons JSON")
    );
    assert_eq!(report.cost, MicroUsd(25));
    assert!(report.written.is_empty());
}

#[tokio::test]
async fn a_budget_below_the_worst_case_call_skips_without_a_call() {
    let dir = tempfile::tempdir().unwrap();
    let f = fake();
    let worst = FALLBACK_INPUT_TOKENS + u64::from(MAX_OUTPUT_TOKENS);
    let report = librarian(&f, kb(dir.path()))
        .record(input(), MicroUsd(worst - 1))
        .await
        .unwrap();
    assert!(report.error.as_deref().unwrap().starts_with("skipped:"));
    assert!(f.requests().is_empty());
    assert_eq!(report.cost, MicroUsd(0));
}

#[test]
fn a_model_without_structured_output_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut no_schema = caps();
    no_schema.structured_output = false;
    let f = Arc::new(FakeProvider::new(pid(), 0).with_model(DEFAULT_MODEL, no_schema));
    assert!(matches!(
        LlmLibrarian::new(f, kb(dir.path())),
        Err(Error::UnknownModel(_))
    ));
}
