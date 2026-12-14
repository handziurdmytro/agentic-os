#![forbid(unsafe_code)]

mod repo_map;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aos_core::{
    BoxFuture, Budget, Complexity, Effort, MicroUsd, ModelRef, NodeId, RequestId, Risk, Scope,
    TaskGraph, TaskNode, validate_glob,
};
use aos_model::{ChatMessage, ChatRequest, Cost, ModelProvider, Part, Role, StopReason};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use repo_map::clean_read_paths;
pub use repo_map::{DEFAULT_MAP_BYTES, MAX_READ_PATHS, MapIndex, RepoMap, repo_map};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Model(#[from] aos_model::Error),
    #[error("planner model {0} is not served by the provider")]
    UnknownModel(String),
    #[error("invalid planner model id: {0}")]
    BadModel(String),
    #[error("the planner returned an invalid plan twice: {}", .0.join("; "))]
    InvalidPlan(Vec<String>),
    #[error("re-planning is disabled for this fixed plan")]
    ReplanDisabled,
}

pub type Result<T> = std::result::Result<T, Error>;

pub const MAX_NODES: usize = 8;
pub const MAX_WRITE_GLOBS: usize = 8;
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
const MAX_OUTPUT_TOKENS: u32 = 16000;
const NODE_KIND: &str = "other";

pub const NODE_KINDS: [&str; 14] = [
    "rename",
    "bugfix",
    "feature",
    "parser",
    "types",
    "errors",
    "refactor",
    "concurrency",
    "client",
    "debug",
    "tests",
    "docs",
    "config",
    "other",
];

fn node_kind(raw: &str) -> String {
    let k = raw.trim().to_ascii_lowercase();
    if NODE_KINDS.contains(&k.as_str()) {
        k
    } else {
        NODE_KIND.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRequest {
    pub request: RequestId,
    pub text: String,
    pub budget: Budget,
    #[serde(default)]
    pub passed: Vec<NodeId>,
    #[serde(default)]
    pub repo_map: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplanRequest {
    pub plan: PlanRequest,
    pub graph: TaskGraph,
    pub passed: Vec<NodeId>,
    pub failed: NodeId,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub graph: TaskGraph,
    pub cost: MicroUsd,
    #[serde(default)]
    pub dropped_paths: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GraphError {
    Empty,
    TooManyNodes {
        count: usize,
    },
    DuplicateId {
        id: NodeId,
    },
    UnknownDep {
        node: NodeId,
        dep: NodeId,
    },
    Cycle {
        nodes: Vec<NodeId>,
    },
    NoVerify {
        node: NodeId,
    },
    NoAcceptance {
        node: NodeId,
    },
    #[serde(other)]
    Unknown,
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GraphError::Empty => write!(f, "the graph has no nodes"),
            GraphError::TooManyNodes { count } => {
                write!(f, "{count} nodes; at most {MAX_NODES} are allowed")
            }
            GraphError::DuplicateId { id } => write!(f, "duplicate node id {id}"),
            GraphError::UnknownDep { node, dep } => {
                write!(f, "node {node} depends on unknown node {dep}")
            }
            GraphError::Cycle { nodes } => {
                let ids: Vec<&str> = nodes.iter().map(NodeId::as_str).collect();
                write!(f, "dependency cycle through {}", ids.join(", "))
            }
            GraphError::NoVerify { node } => write!(f, "node {node} has no verify command"),
            GraphError::NoAcceptance { node } => {
                write!(f, "node {node} has no acceptance criterion")
            }
            GraphError::Unknown => write!(f, "unknown graph error"),
        }
    }
}

pub fn validate(graph: &TaskGraph) -> std::result::Result<(), Vec<GraphError>> {
    validate_against(graph, &BTreeSet::new())
}

pub fn validate_against(
    graph: &TaskGraph,
    external: &BTreeSet<NodeId>,
) -> std::result::Result<(), Vec<GraphError>> {
    let mut errors = Vec::new();
    if graph.nodes.is_empty() {
        errors.push(GraphError::Empty);
    }
    if graph.nodes.len() > MAX_NODES {
        errors.push(GraphError::TooManyNodes {
            count: graph.nodes.len(),
        });
    }
    let mut ids = BTreeSet::new();
    for n in &graph.nodes {
        if !ids.insert(n.id.clone()) || external.contains(&n.id) {
            errors.push(GraphError::DuplicateId { id: n.id.clone() });
        }
        if n.verify.iter().all(|c| c.trim().is_empty()) {
            errors.push(GraphError::NoVerify { node: n.id.clone() });
        }
        if n.acceptance.iter().all(|a| a.trim().is_empty()) {
            errors.push(GraphError::NoAcceptance { node: n.id.clone() });
        }
    }
    for n in &graph.nodes {
        for d in &n.deps {
            if !ids.contains(d) && !external.contains(d) {
                errors.push(GraphError::UnknownDep {
                    node: n.id.clone(),
                    dep: d.clone(),
                });
            }
        }
    }
    if let Some(nodes) = find_cycle(graph, &ids) {
        errors.push(GraphError::Cycle { nodes });
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn find_cycle(graph: &TaskGraph, ids: &BTreeSet<NodeId>) -> Option<Vec<NodeId>> {
    let mut indegree: BTreeMap<&NodeId, usize> = ids.iter().map(|id| (id, 0)).collect();
    let mut dependents: BTreeMap<&NodeId, Vec<&NodeId>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for n in &graph.nodes {
        if !seen.insert(&n.id) {
            continue;
        }
        let deps: BTreeSet<&NodeId> = n.deps.iter().filter(|d| ids.contains(*d)).collect();
        if let Some(count) = indegree.get_mut(&n.id) {
            *count = deps.len();
        }
        for d in deps {
            dependents.entry(d).or_default().push(&n.id);
        }
    }
    let mut queue: Vec<&NodeId> = indegree
        .iter()
        .filter(|(_, c)| **c == 0)
        .map(|(id, _)| *id)
        .collect();
    while let Some(id) = queue.pop() {
        for next in dependents.get(id).into_iter().flatten() {
            if let Some(count) = indegree.get_mut(next) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    queue.push(next);
                }
            }
        }
        indegree.remove(id);
    }
    if indegree.is_empty() {
        None
    } else {
        Some(indegree.into_keys().cloned().collect())
    }
}

pub trait Planner: Send + Sync {
    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>>;
    fn replan(&self, request: ReplanRequest) -> BoxFuture<'_, Result<Plan>>;
}

const SYSTEM_PROMPT: &str = "You are the planner of a coding agent system. \
You decompose one software request into a small graph of task nodes. \
Each node is executed by a separate coding agent working in the same directory, \
in dependency order, and is accepted only if all of its verify commands exit 0.\n\
Rules:\n\
- Use between 1 and 8 nodes. Prefer fewer: one node is right for a small request.\n\
- Each node is small and independently verifiable: one coherent change with a clear goal.\n\
- `id` is short kebab-case, unique in the graph. `deps` lists ids of nodes that must pass first; no cycles.\n\
- `goal` says what to do; `acceptance` lists 1 to 5 checkable criteria.\n\
- `verify` is mandatory: shell commands (sh -c) run from the working directory that exit 0 if and only if \
the node is done. They must be deterministic, quick, need no network and no user input. \
Prefer the project's existing test or build commands (cargo test, npm test, make check, pytest) scoped to the change; \
otherwise use test, grep -q, diff or a short script. Never use a command that always succeeds.\n\
- `complexity` 1 to 5: 1 mechanical one-file edit, 2 known pattern in two files, 3 feature inside one module, \
4 cross-module design or ambiguous spec, 5 architecture, security or concurrency.\n\
- `read`: 1 to 8 repository paths the node's agent needs to read or edit, each taken from the Repository files list or a new file the node creates inside an existing directory. Relative paths only, no `..`. Do not list files the node does not need.\n\
- `write`: 0 to 8 repository-relative globs of the paths the node's agent may create, change or delete (`*` stays inside one path segment, `**` spans segments, e.g. `src/parser/**`). The agent is refused writes outside them, so include every file the node must touch, tests and new files too. An empty list leaves writes unrestricted. Relative paths only, no `..`, no `[`, `{` or `\\`.\n\
- `kind`: one of rename, bugfix, feature, parser, types, errors, refactor, concurrency, client, debug, tests, docs, config, other; \
the closest match for the kind of change the node makes.\n\
- `risk`: low (local, easily reverted), medium (shared code or public API), high (irreversible operations or security).\n\
Return only the JSON object described by the schema.";

pub fn plan_schema() -> Value {
    let strings = json!({"type": "array", "items": {"type": "string"}});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["nodes"],
        "properties": {
            "nodes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "title", "kind", "goal", "acceptance", "read", "write", "verify", "complexity", "risk", "deps"],
                    "properties": {
                        "id": {"type": "string"},
                        "title": {"type": "string"},
                        "kind": {"type": "string", "enum": NODE_KINDS},
                        "goal": {"type": "string"},
                        "acceptance": strings,
                        "read": strings,
                        "write": strings,
                        "verify": strings,
                        "complexity": {"type": "integer"},
                        "risk": {"type": "string", "enum": ["low", "medium", "high"]},
                        "deps": strings
                    }
                }
            }
        }
    })
}

#[derive(Debug, Deserialize)]
struct DraftPlan {
    nodes: Vec<DraftNode>,
}

#[derive(Debug, Deserialize)]
struct DraftNode {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    acceptance: Vec<String>,
    #[serde(default)]
    read: Vec<String>,
    #[serde(default)]
    write: Vec<String>,
    #[serde(default)]
    verify: Vec<String>,
    complexity: i64,
    risk: String,
    #[serde(default)]
    deps: Vec<String>,
}

fn clean_write_globs(id: &NodeId, raw: Vec<String>, issues: &mut Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for g in raw {
        let g = g.trim().trim_start_matches("./").to_owned();
        match validate_glob(&g) {
            Ok(()) if !kept.contains(&g) => kept.push(g),
            Ok(()) => {}
            Err(e) => issues.push(format!("node {id}: invalid write glob: {e}")),
        }
    }
    if kept.len() > MAX_WRITE_GLOBS {
        issues.push(format!(
            "node {id}: {} write globs; at most {MAX_WRITE_GLOBS} are allowed",
            kept.len()
        ));
    }
    kept
}

fn strip_fences(text: &str) -> &str {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("```") else {
        return t;
    };
    let rest = rest.split_once('\n').map_or(rest, |(_, body)| body);
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

pub fn parse_plan(
    request: &RequestId,
    text: &str,
    external: &BTreeSet<NodeId>,
) -> std::result::Result<TaskGraph, Vec<String>> {
    parse_plan_in(request, text, external, &MapIndex::default()).map(|(graph, _)| graph)
}

pub fn parse_plan_in(
    request: &RequestId,
    text: &str,
    external: &BTreeSet<NodeId>,
    index: &MapIndex,
) -> std::result::Result<(TaskGraph, usize), Vec<String>> {
    let draft: DraftPlan = serde_json::from_str(strip_fences(text))
        .map_err(|e| vec![format!("the response is not valid plan JSON: {e}")])?;
    let mut issues = Vec::new();
    let mut nodes = Vec::with_capacity(draft.nodes.len());
    let mut dropped = 0;
    for (i, d) in draft.nodes.into_iter().enumerate() {
        let id = match NodeId::new(d.id.trim()) {
            Ok(id) => id,
            Err(_) => {
                issues.push(format!("node #{} has an empty id", i + 1));
                continue;
            }
        };
        let complexity = match u8::try_from(d.complexity)
            .ok()
            .and_then(|c| Complexity::new(c).ok())
        {
            Some(c) => c,
            None => {
                issues.push(format!(
                    "node {id}: complexity {} is not in 1..=5",
                    d.complexity
                ));
                continue;
            }
        };
        let risk = match d.risk.as_str() {
            "low" => Risk::Low,
            "medium" => Risk::Medium,
            "high" => Risk::High,
            other => {
                issues.push(format!("node {id}: unknown risk {other:?}"));
                continue;
            }
        };
        let mut deps = Vec::with_capacity(d.deps.len());
        for dep in d.deps {
            match NodeId::new(dep.trim()) {
                Ok(dep) => deps.push(dep),
                Err(_) => issues.push(format!("node {id}: empty dependency id")),
            }
        }
        let title = if d.title.trim().is_empty() {
            id.to_string()
        } else {
            d.title
        };
        let (read, lost) = clean_read_paths(d.read, index);
        dropped += lost;
        let write = clean_write_globs(&id, d.write, &mut issues);
        nodes.push(TaskNode {
            id,
            title,
            kind: node_kind(&d.kind),
            goal: d.goal,
            acceptance: d.acceptance,
            scope: Scope { read, write },
            deps,
            complexity,
            risk,
            verify: d
                .verify
                .into_iter()
                .filter(|c| !c.trim().is_empty())
                .collect(),
            kb_refs: Vec::new(),
            budget: Budget::default(),
        });
    }
    let graph = TaskGraph {
        request: request.clone(),
        nodes,
    };
    if let Err(errors) = validate_against(&graph, external) {
        issues.extend(errors.iter().map(ToString::to_string));
    }
    if issues.is_empty() {
        Ok((graph, dropped))
    } else {
        Err(issues)
    }
}

pub struct LlmPlanner {
    provider: Arc<dyn ModelProvider>,
    model: ModelRef,
    effort: Effort,
}

impl LlmPlanner {
    pub fn new(provider: Arc<dyn ModelProvider>) -> Result<Self> {
        Self::with_model(provider, DEFAULT_MODEL)
    }

    pub fn with_model(provider: Arc<dyn ModelProvider>, model: &str) -> Result<Self> {
        if provider.capabilities(model).is_none() {
            return Err(Error::UnknownModel(model.to_owned()));
        }
        let effort = if model.contains("sonnet") || model.contains("haiku") {
            Effort::Medium
        } else {
            Effort::High
        };
        let model = ModelRef::new(provider.provider().clone(), model)
            .map_err(|e| Error::BadModel(e.to_string()))?;
        Ok(Self {
            provider,
            model,
            effort,
        })
    }

    pub fn model(&self) -> &ModelRef {
        &self.model
    }

    pub fn effort(&self) -> Effort {
        self.effort
    }

    fn request(&self, messages: Vec<ChatMessage>) -> ChatRequest {
        ChatRequest {
            model: self.model.clone(),
            system: vec![Part::Text {
                text: SYSTEM_PROMPT.to_owned(),
            }],
            messages,
            tools: Vec::new(),
            max_output_tokens: MAX_OUTPUT_TOKENS,
            effort: Some(self.effort),
            output_schema: Some(plan_schema()),
            cache: Vec::new(),
            advisor: None,
        }
    }

    async fn ask(
        &self,
        request: &RequestId,
        prompt: String,
        map: &str,
        external: &BTreeSet<NodeId>,
    ) -> Result<Plan> {
        let index = MapIndex::parse(map);
        let mut messages = vec![user(prompt)];
        let mut cost = MicroUsd(0);
        let mut issues = Vec::new();
        for round in 0..2 {
            if round == 1 {
                messages.push(user(format!(
                    "The plan was rejected:\n- {}\nReturn a corrected plan as the JSON object only.",
                    issues.join("\n- ")
                )));
            }
            let resp = self.provider.send(self.request(messages.clone())).await?;
            if let Cost::Priced(c) = resp.cost {
                cost = cost.saturating_add(c);
            }
            let text: String = resp
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let parsed = if resp.stop == StopReason::MaxTokens {
                Err(vec![
                    "the response was cut off at the output token limit; use fewer, shorter nodes"
                        .to_owned(),
                ])
            } else {
                parse_plan_in(request, &text, external, &index)
            };
            match parsed {
                Ok((graph, dropped_paths)) => {
                    return Ok(Plan {
                        graph,
                        cost,
                        dropped_paths,
                    });
                }
                Err(found) => issues = found,
            }
            messages.push(ChatMessage {
                role: Role::Assistant,
                parts: resp.parts,
            });
        }
        Err(Error::InvalidPlan(issues))
    }
}

fn user(text: String) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        parts: vec![Part::Text { text }],
    }
}

fn map_section(map: &str) -> &str {
    if map.trim().is_empty() { "(none)" } else { map }
}

fn describe(node: &TaskNode) -> String {
    format!(
        "- {} ({}): {}\n  verify: {}",
        node.id,
        node.title,
        node.goal,
        node.verify.join(" && ")
    )
}

pub struct FixedPlanner {
    graph: TaskGraph,
    replanner: Option<Arc<dyn Planner>>,
}

impl FixedPlanner {
    pub fn new(graph: TaskGraph) -> Self {
        Self {
            graph,
            replanner: None,
        }
    }

    #[must_use]
    pub fn with_replanner(mut self, planner: Arc<dyn Planner>) -> Self {
        self.replanner = Some(planner);
        self
    }
}

impl Planner for FixedPlanner {
    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>> {
        let mut graph = self.graph.clone();
        graph.request = request.request;
        Box::pin(async move {
            Ok(Plan {
                graph,
                cost: MicroUsd(0),
                dropped_paths: 0,
            })
        })
    }

    fn replan(&self, request: ReplanRequest) -> BoxFuture<'_, Result<Plan>> {
        match &self.replanner {
            Some(p) => p.replan(request),
            None => Box::pin(async { Err(Error::ReplanDisabled) }),
        }
    }
}

impl Planner for LlmPlanner {
    fn plan(&self, request: PlanRequest) -> BoxFuture<'_, Result<Plan>> {
        Box::pin(async move {
            let prompt = format!(
                "Request:\n{}\n\nRepository files:\n{}\n\nDecompose it into task nodes.",
                request.text,
                map_section(&request.repo_map)
            );
            let passed: BTreeSet<NodeId> = request.passed.iter().cloned().collect();
            self.ask(&request.request, prompt, &request.repo_map, &passed)
                .await
        })
    }

    fn replan(&self, request: ReplanRequest) -> BoxFuture<'_, Result<Plan>> {
        Box::pin(async move {
            let passed: BTreeSet<NodeId> = request.passed.iter().cloned().collect();
            let done: Vec<String> = request
                .graph
                .nodes
                .iter()
                .filter(|n| passed.contains(&n.id))
                .map(describe)
                .collect();
            let failed: Vec<String> = request
                .graph
                .nodes
                .iter()
                .filter(|n| n.id == request.failed)
                .map(describe)
                .collect();
            let pending: Vec<String> = request
                .graph
                .nodes
                .iter()
                .filter(|n| !passed.contains(&n.id) && n.id != request.failed)
                .map(describe)
                .collect();
            let or_none = |v: Vec<String>| {
                if v.is_empty() {
                    "(none)".to_owned()
                } else {
                    v.join("\n")
                }
            };
            let prompt = format!(
                "Request:\n{}\n\nRepository files:\n{}\n\nThese nodes already passed verification; their work is in the directory and must not be redone:\n{}\n\n\
This node failed verification on every attempt:\n{}\nLast failure:\n{}\n\n\
These nodes were not started and are dropped unless you plan them again:\n{}\n\n\
Plan all the remaining work as a new graph. Use new ids that differ from all ids above. \
`deps` may name the passed nodes. Split or restate the failed node so each part is achievable and verifiable.",
                request.plan.text,
                map_section(&request.plan.repo_map),
                or_none(done),
                or_none(failed),
                request.reason,
                or_none(pending)
            );
            let external: BTreeSet<NodeId> = request
                .graph
                .nodes
                .iter()
                .map(|n| n.id.clone())
                .chain(request.plan.passed.iter().cloned())
                .collect();
            let mut plan = self
                .ask(
                    &request.plan.request,
                    prompt,
                    &request.plan.repo_map,
                    &external,
                )
                .await?;
            for node in &mut plan.graph.nodes {
                node.deps.retain(|d| {
                    !request.graph.nodes.iter().any(|n| &n.id == d) || request.passed.contains(d)
                });
            }
            Ok(plan)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_core::ProviderId;
    use aos_model::fake::FakeProvider;
    use aos_model::{ChatResponse, ModelCapabilities, Usage};

    fn caps() -> ModelCapabilities {
        ModelCapabilities {
            context_window: 1_000_000,
            max_output: 128_000,
            tool_use: true,
            effort: true,
            prompt_cache: true,
            advisor: false,
            structured_output: true,
            exact_token_count: false,
        }
    }

    fn fake() -> Arc<FakeProvider> {
        Arc::new(
            FakeProvider::new(ProviderId::new("fake").unwrap(), 0)
                .with_model(DEFAULT_MODEL, caps())
                .with_model("claude-sonnet-5-5", caps()),
        )
    }

    fn reply(text: &str, cost: u64) -> aos_model::Result<ChatResponse> {
        Ok(ChatResponse {
            model: ModelRef::new(ProviderId::new("fake").unwrap(), DEFAULT_MODEL).unwrap(),
            parts: vec![Part::Text { text: text.into() }],
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            cost: Cost::Priced(MicroUsd(cost)),
        })
    }

    fn node_json(id: &str, deps: &[&str]) -> Value {
        json!({
            "id": id, "title": format!("do {id}"), "goal": "g", "acceptance": ["a"],
            "verify": ["true"], "complexity": 2, "risk": "low", "deps": deps
        })
    }

    fn plan_text(nodes: Vec<Value>) -> String {
        json!({ "nodes": nodes }).to_string()
    }

    fn req() -> PlanRequest {
        PlanRequest {
            request: RequestId::new("r1").unwrap(),
            text: "make it so".into(),
            budget: Budget::default(),
            passed: Vec::new(),
            repo_map: String::new(),
        }
    }

    fn graph_node(id: &str, deps: &[&str]) -> TaskNode {
        TaskNode {
            id: NodeId::new(id).unwrap(),
            title: id.into(),
            kind: NODE_KIND.into(),
            goal: "g".into(),
            acceptance: vec!["a".into()],
            scope: Scope::default(),
            deps: deps.iter().map(|d| NodeId::new(*d).unwrap()).collect(),
            complexity: Complexity::new(1).unwrap(),
            risk: Risk::Low,
            verify: vec!["true".into()],
            kb_refs: vec![],
            budget: Budget::default(),
        }
    }

    fn graph(nodes: Vec<TaskNode>) -> TaskGraph {
        TaskGraph {
            request: RequestId::new("r").unwrap(),
            nodes,
        }
    }

    #[test]
    fn validate_accepts_dag() {
        let g = graph(vec![
            graph_node("a", &[]),
            graph_node("b", &["a"]),
            graph_node("c", &["a", "b"]),
        ]);
        assert_eq!(validate(&g), Ok(()));
    }

    #[test]
    fn validate_reports_duplicates_unknown_deps_and_cycles() {
        let g = graph(vec![
            graph_node("a", &["c"]),
            graph_node("a", &[]),
            graph_node("b", &["zz"]),
            graph_node("c", &["d"]),
            graph_node("d", &["c"]),
        ]);
        let errors = validate(&g).unwrap_err();
        assert!(errors.contains(&GraphError::DuplicateId {
            id: NodeId::new("a").unwrap()
        }));
        assert!(errors.contains(&GraphError::UnknownDep {
            node: NodeId::new("b").unwrap(),
            dep: NodeId::new("zz").unwrap()
        }));
        let cycle = errors
            .iter()
            .find_map(|e| match e {
                GraphError::Cycle { nodes } => Some(nodes.clone()),
                _ => None,
            })
            .unwrap();
        assert!(cycle.contains(&NodeId::new("c").unwrap()));
        assert!(cycle.contains(&NodeId::new("d").unwrap()));
        assert!(!cycle.contains(&NodeId::new("b").unwrap()));
    }

    #[test]
    fn validate_rejects_empty_and_missing_verify() {
        assert_eq!(validate(&graph(vec![])), Err(vec![GraphError::Empty]));
        let mut n = graph_node("a", &[]);
        n.verify = vec![" ".into()];
        assert_eq!(
            validate(&graph(vec![n])),
            Err(vec![GraphError::NoVerify {
                node: NodeId::new("a").unwrap()
            }])
        );
    }

    #[test]
    fn validate_against_allows_external_deps() {
        let g = graph(vec![graph_node("b", &["a"])]);
        let ext: BTreeSet<NodeId> = [NodeId::new("a").unwrap()].into();
        assert_eq!(validate_against(&g, &ext), Ok(()));
        let clash = graph(vec![graph_node("a", &[])]);
        assert!(validate_against(&clash, &ext).is_err());
    }

    #[test]
    fn unknown_graph_error_deserializes() {
        let e: GraphError = serde_json::from_str(r#"{"kind":"from_the_future"}"#).unwrap();
        assert_eq!(e, GraphError::Unknown);
    }

    #[test]
    fn parse_strips_fences() {
        let text = format!("```json\n{}\n```", plan_text(vec![node_json("a", &[])]));
        let g = parse_plan(&RequestId::new("r").unwrap(), &text, &BTreeSet::new()).unwrap();
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.nodes[0].kind, NODE_KIND);
    }

    #[test]
    fn node_kind_comes_from_the_fixed_vocabulary() {
        let mut known = node_json("a", &[]);
        known["kind"] = json!("Bugfix");
        let mut unknown = node_json("b", &[]);
        unknown["kind"] = json!("frobnicate");
        let g = parse_plan(
            &RequestId::new("r").unwrap(),
            &plan_text(vec![known, unknown, node_json("c", &[])]),
            &BTreeSet::new(),
        )
        .unwrap();
        let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
        assert_eq!(kinds, ["bugfix", "other", "other"]);
        let schema = plan_schema();
        let item = &schema["properties"]["nodes"]["items"];
        assert_eq!(item["properties"]["kind"]["enum"], json!(NODE_KINDS));
        assert!(
            item["required"]
                .as_array()
                .unwrap()
                .contains(&json!("kind"))
        );
    }

    #[tokio::test]
    async fn valid_plan_first_try() {
        let f = fake();
        f.push(reply(
            &plan_text(vec![node_json("a", &[]), node_json("b", &["a"])]),
            7,
        ));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let plan = planner.plan(req()).await.unwrap();
        assert_eq!(plan.graph.nodes.len(), 2);
        assert_eq!(plan.graph.request.as_str(), "r1");
        assert_eq!(plan.cost, MicroUsd(7));
        let sent = f.requests();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].output_schema.is_some());
        assert!(sent[0].tools.is_empty());
        assert_eq!(sent[0].effort, Some(Effort::High));
        assert_eq!(sent[0].model.model, DEFAULT_MODEL);
    }

    #[tokio::test]
    async fn invalid_then_valid_retries_with_errors() {
        let f = fake();
        f.push(reply("not json", 1));
        f.push(reply(&plan_text(vec![node_json("a", &[])]), 2));
        let planner = LlmPlanner::with_model(f.clone(), "claude-sonnet-5-5").unwrap();
        let plan = planner.plan(req()).await.unwrap();
        assert_eq!(plan.cost, MicroUsd(3));
        let sent = f.requests();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].effort, Some(Effort::Medium));
        assert_eq!(sent[1].messages.len(), 3);
        let Part::Text { text } = &sent[1].messages[2].parts[0] else {
            panic!("expected text");
        };
        assert!(text.contains("not valid plan JSON"), "{text}");
    }

    #[tokio::test]
    async fn cycle_rejected_twice_is_typed_error() {
        let f = fake();
        let cyclic = plan_text(vec![node_json("a", &["b"]), node_json("b", &["a"])]);
        f.push(reply(&cyclic, 1));
        f.push(reply(&cyclic, 1));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let err = planner.plan(req()).await.unwrap_err();
        let Error::InvalidPlan(issues) = err else {
            panic!("expected InvalidPlan, got {err:?}");
        };
        assert!(issues.iter().any(|i| i.contains("cycle")), "{issues:?}");
        assert_eq!(f.requests().len(), 2);
    }

    #[tokio::test]
    async fn replan_keeps_deps_on_passed_nodes_only() {
        let f = fake();
        f.push(reply(
            &plan_text(vec![node_json("b2", &["a"]), node_json("b3", &["b2"])]),
            1,
        ));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let old = graph(vec![graph_node("a", &[]), graph_node("b", &["a"])]);
        let plan = planner
            .replan(ReplanRequest {
                plan: req(),
                graph: old,
                passed: vec![NodeId::new("a").unwrap()],
                failed: NodeId::new("b").unwrap(),
                reason: "boom".into(),
            })
            .await
            .unwrap();
        assert_eq!(plan.graph.nodes.len(), 2);
        assert_eq!(plan.graph.nodes[0].deps, vec![NodeId::new("a").unwrap()]);
        let Part::Text { text } = &f.requests()[0].messages[0].parts[0] else {
            panic!("expected text");
        };
        assert!(text.contains("boom"));
    }

    #[tokio::test]
    async fn plan_may_depend_on_earlier_passed_nodes_but_not_reuse_their_ids() {
        let f = fake();
        f.push(reply(&plan_text(vec![node_json("a", &[])]), 1));
        f.push(reply(&plan_text(vec![node_json("b", &["a"])]), 1));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let mut request = req();
        request.passed = vec![NodeId::new("a").unwrap()];
        let plan = planner.plan(request).await.unwrap();
        assert_eq!(plan.graph.nodes[0].deps, vec![NodeId::new("a").unwrap()]);
        assert_eq!(f.requests().len(), 2);
        let Part::Text { text } = &f.requests()[1].messages[2].parts[0] else {
            panic!("expected text");
        };
        assert!(text.contains("duplicate node id a"), "{text}");
    }

    fn with_read(id: &str, read: &[&str]) -> Value {
        let mut n = node_json(id, &[]);
        n["read"] = json!(read);
        n
    }

    #[tokio::test]
    async fn planner_message_carries_the_repository_map() {
        let f = fake();
        f.push(reply(&plan_text(vec![node_json("a", &[])]), 1));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let mut r = req();
        r.repo_map = "src/lib.rs (3 lines): fn a".into();
        planner.plan(r).await.unwrap();
        let Part::Text { text } = &f.requests()[0].messages[0].parts[0] else {
            panic!("expected text");
        };
        assert!(
            text.contains("Repository files:\nsrc/lib.rs (3 lines): fn a"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn replan_message_carries_the_repository_map() {
        let f = fake();
        f.push(reply(&plan_text(vec![node_json("b2", &[])]), 1));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let mut r = req();
        r.repo_map = "docs/x.md (1 lines)".into();
        planner
            .replan(ReplanRequest {
                plan: r,
                graph: graph(vec![graph_node("b", &[])]),
                passed: vec![],
                failed: NodeId::new("b").unwrap(),
                reason: "boom".into(),
            })
            .await
            .unwrap();
        let Part::Text { text } = &f.requests()[0].messages[0].parts[0] else {
            panic!("expected text");
        };
        assert!(
            text.contains("Repository files:\ndocs/x.md (1 lines)"),
            "{text}"
        );
    }

    #[test]
    fn schema_requires_read_paths() {
        let schema = plan_schema();
        let item = &schema["properties"]["nodes"]["items"];
        let required: Vec<&str> = item["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(required.contains(&"read"));
        assert_eq!(item["properties"]["read"]["type"], "array");
    }

    #[test]
    fn schema_asks_for_write_globs_and_stays_closed() {
        let schema = plan_schema();
        let item = &schema["properties"]["nodes"]["items"];
        let required: Vec<&str> = item["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(required.contains(&"write"));
        assert_eq!(item["properties"]["write"]["type"], "array");
        assert_eq!(item["properties"]["write"]["items"]["type"], "string");
        assert_eq!(item["additionalProperties"], false);
        let props = item["properties"].as_object().unwrap();
        assert_eq!(props.len(), required.len());
    }

    fn with_write(id: &str, write: &[&str]) -> Value {
        let mut n = node_json(id, &[]);
        n["write"] = json!(write);
        n
    }

    #[test]
    fn write_globs_land_in_scope_write() {
        let text = plan_text(vec![
            with_write("a", &["./src/a.rs", "src/a.rs", " tests/** "]),
            node_json("b", &[]),
        ]);
        let graph = parse_plan(&RequestId::new("r").unwrap(), &text, &BTreeSet::new()).unwrap();
        assert_eq!(graph.nodes[0].scope.write, ["src/a.rs", "tests/**"]);
        assert!(graph.nodes[1].scope.write.is_empty());
    }

    #[test]
    fn invalid_or_too_many_write_globs_are_plan_errors() {
        let r = RequestId::new("r").unwrap();
        for bad in [
            "/etc/passwd",
            "../x",
            "src/../../x",
            "src/[ab].rs",
            "a**",
            "",
        ] {
            let text = plan_text(vec![with_write("a", &[bad])]);
            let issues = parse_plan(&r, &text, &BTreeSet::new()).unwrap_err();
            assert!(
                issues
                    .iter()
                    .any(|i| i.contains("node a: invalid write glob")),
                "{bad:?}: {issues:?}"
            );
        }
        let many: Vec<String> = (0..9).map(|i| format!("src/f{i}.rs")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let issues = parse_plan(
            &r,
            &plan_text(vec![with_write("a", &many)]),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(
            issues.iter().any(|i| i.contains("9 write globs")),
            "{issues:?}"
        );
    }

    #[tokio::test]
    async fn invalid_write_glob_is_retried_with_the_error() {
        let f = fake();
        f.push(reply(&plan_text(vec![with_write("a", &["/abs/x.rs"])]), 1));
        f.push(reply(&plan_text(vec![with_write("a", &["src/x.rs"])]), 1));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let plan = planner.plan(req()).await.unwrap();
        assert_eq!(plan.graph.nodes[0].scope.write, ["src/x.rs"]);
        let sent = f.requests();
        assert_eq!(sent.len(), 2);
        let Part::Text { text } = &sent[1].messages[2].parts[0] else {
            panic!("expected text");
        };
        assert!(text.contains("invalid write glob"), "{text}");
    }

    #[tokio::test]
    async fn read_paths_land_in_scope_and_bad_ones_are_dropped() {
        let f = fake();
        f.push(reply(
            &plan_text(vec![with_read(
                "a",
                &[
                    "src/lib.rs",
                    "/etc/passwd",
                    "../x",
                    "src/new.rs",
                    "ghost/new.rs",
                ],
            )]),
            1,
        ));
        let planner = LlmPlanner::new(f.clone()).unwrap();
        let mut r = req();
        r.repo_map = "src/lib.rs (3 lines): fn a\nREADME.md (1 lines)".into();
        let plan = planner.plan(r).await.unwrap();
        assert_eq!(plan.graph.nodes[0].scope.read, ["src/lib.rs", "src/new.rs"]);
        assert!(plan.graph.nodes[0].scope.write.is_empty());
        assert_eq!(plan.dropped_paths, 3);
    }

    #[test]
    fn missing_read_is_not_an_error() {
        let text = plan_text(vec![node_json("a", &[])]);
        let graph = parse_plan(&RequestId::new("r").unwrap(), &text, &BTreeSet::new()).unwrap();
        assert!(graph.nodes[0].scope.read.is_empty());
    }

    #[test]
    fn unknown_model_rejected() {
        assert!(matches!(
            LlmPlanner::with_model(fake(), "nope"),
            Err(Error::UnknownModel(_))
        ));
    }
}

#[cfg(test)]
mod fixed_tests {
    use super::*;

    fn graph() -> TaskGraph {
        TaskGraph {
            request: RequestId::new("placeholder").unwrap(),
            nodes: vec![TaskNode {
                id: NodeId::new("T-0001").unwrap(),
                title: "card".into(),
                kind: "docs".into(),
                goal: "write it".into(),
                acceptance: vec!["it exists".into()],
                scope: Scope::default(),
                deps: vec![],
                complexity: Complexity::new(2).unwrap(),
                risk: Risk::Low,
                verify: vec!["true".into()],
                kb_refs: vec![],
                budget: Budget::default(),
            }],
        }
    }

    fn request() -> PlanRequest {
        PlanRequest {
            request: RequestId::new("req-card").unwrap(),
            text: "card".into(),
            budget: Budget::default(),
            passed: vec![],
            repo_map: String::new(),
        }
    }

    #[tokio::test]
    async fn fixed_plan_is_free_carries_the_request_id_and_refuses_replans() {
        let p = FixedPlanner::new(graph());
        let plan = p.plan(request()).await.unwrap();
        assert_eq!(plan.cost, MicroUsd(0));
        assert_eq!(plan.graph.request.as_str(), "req-card");
        assert_eq!(plan.graph.nodes, graph().nodes);
        assert!(validate(&plan.graph).is_ok());
        let replan = ReplanRequest {
            plan: request(),
            graph: plan.graph,
            passed: vec![],
            failed: NodeId::new("T-0001").unwrap(),
            reason: "verify failed".into(),
        };
        assert!(matches!(p.replan(replan).await, Err(Error::ReplanDisabled)));
    }
}
