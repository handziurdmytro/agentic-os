---
id: aos-ui
type: module
title: aos-ui (the aos ui page and its JSON API)
summary: Frontend contract for `aos ui`: fragment token, Host/Origin guard, 22 routes (SSE stream, follow-ups), session states, EventKind JSON, rollback points, approvals. Rewrite the page from this card.
tags: [module, ui, frontend, api, cli, approval, rollback]
related: [adr-0026-parallel-nodes-in-worktrees, adr-0021-request-follow-ups, aos-cli, aos-harness, aos-core, aos-store, aos-sandbox, aos-tools, aos-model, adr-0002-event-log-source-of-truth, adr-0013-event-vocabulary-tool-call-protocol, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0015-spend-carried-across-resume, adr-0017-per-call-shell-risk-classification]
sources: [crates/aos-cli/src/ui.rs, crates/aos-kernel/src/lib.rs::outcome_from_events, crates/aos-cli/src/ui/http.rs, crates/aos-cli/src/ui/approvals.rs, crates/aos-cli/src/main.rs, crates/aos-cli/README.md, crates/aos-core/src/event.rs::EventKind, crates/aos-harness/src/rollback.rs::rollback_points, crates/aos-sandbox/src/checkpoint.rs::FileChange, crates/aos-model/src/chat.rs::Part, ui/viewer.html, crates/aos-cli/tests/ui.rs, crates/aos-cli/tests/ui.rs::api_requires_token_and_local_host]
status: active
confidence: verified
last_verified: 2026-12-14@ee67b28
---
# aos-ui

Responsibility: localhost page and JSON API over the event log for one `aos ui` process.
Code: `ui.rs`, `ui/http.rs` (routes, guard), `ui/approvals.rs`. The page `ui/viewer.html` is embedded
by `include_str!`: rebuild with `cargo build -p aos-cli` after editing it.

## Launch and auth
- `aos ui [--port 7700] [--db PATH] [--sandbox bwrap|none] [--ro-path P]... [--network] [--allow-cmd P]...`
  binds `127.0.0.1:<port>` (`--port 0`: free port) and prints `aos ui: http://127.0.0.1:<port>/#token=<token>` once (`main.rs`).
- Token: 16 random bytes from `/dev/urandom`, hex, per launch, memory only (`ui.rs::random_token`).
- Page: reads `#token=` from `location.hash`, keeps it in `sessionStorage`, strips it from the URL; sends header `x-aos-token` on every `/api/` call.
- Guard on every route, `/` included (`http.rs::guard`): `Host` must be `127.0.0.1:<port>` or `localhost:<port>` (else 403 `forbidden host`); a present `Origin` must be `http://` plus one of those (else 403 `forbidden origin`); `/api` and `/api/*` need the token, constant-time compared (else 401). No CORS headers. Test: `tests/ui.rs::api_requires_token_and_local_host`.
- Streaming: token only in the `x-aos-token` header, never in the query (it would reach logs). Browsers must use `fetch()` with a `ReadableStream` reader and parse SSE themselves: `EventSource` cannot send headers (2026-12-09). Uses `futures-util` (workspace dep) for the stream; no new axum feature.
- Errors: `{"error": "<text>"}`; unknown routes and methods 404; bad input 400. Ctrl-C cancels live runs, waits up to 5 s (`http.rs::serve`).

## Routes (`GET /` returns the HTML page, `text/html`, `no-store`)
| Method, path | Request | Success | Other statuses |
|---|---|---|---|
| GET `/api/config` | - | 200 `{models: [str], sandbox: "bwrap"\|"none", network: bool, db: str}` | - |
| GET `/api/sessions` | - | 200 `SessionSummary[]`, newest first | 500 on log error |
| GET `/api/sessions/{id}/events?from=N` | query `from`, default 0 | 200 `Event[]` with `seq >= N` | 400 bad id |
| GET `/api/sessions/{id}/stream?from=N` | query `from` (default 0); header `Last-Event-ID` = last seen seq, resume at max(`from`, id+1) | 200 `text/event-stream`, `no-store`: stored events with `seq >= N`, then new ones (log re-read every 250 ms); message `id: <seq>`, `event: event`, `data: <Event JSON as /events>`; `: keepalive` every 15 s; when the session is not live and a read finds nothing new: `event: end`, `data: {"state": "<as /api/sessions>"}`, then close; works for run and request sessions; stops on client disconnect and on shutdown (tests/ui.rs::stream_delivers_events_appended_while_open) | 400 bad id; 404 unknown session |
| POST `/api/runs` | `{task, workdir, model?, effort?, max_turns?}` | 201 `{session}` | 400 empty task, `max_turns` 0, bad workdir or db inside workdir |
| POST `/api/sessions/{id}/stop` | - | 202 `{}` | 409 not running |
| POST `/api/sessions/{id}/resume` | `{max_turns?}` or empty body | 202 `{session}` | 400 bad id; 404 unknown session; 409 running, completed, waits for a message, or budget already exhausted |
| POST `/api/sessions/{id}/message` | `{text, max_turns?}` | 202 `{session}` | 400 empty text or not `needs_message`; 409 running |
| GET `/api/stats` | - | 200 `{buckets: [{kind, complexity, rung: {tier, effort, advisor}, n, passed, pass_rate, mean_cost}], picks: [{kind, complexity, rung, source, expected_cost, n}]}`, costs in micro-USD; `picks` is the default `StatsRouter` with exploration off, per (kind, complexity) with complexity 1-5 (test: tests/ui.rs::stats_route_returns_buckets_and_needs_the_token) | 500 on log error |
| GET `/api/approvals` | - | 200 `PendingApproval[]` | - |
| POST `/api/approvals/{session}/{call_id}` | `{approved: bool}` | 204, no body | 404 no pending approval |
| GET `/api/sessions/{id}/rollback-points` | - | 200 `RollbackPoint[]` | 404 unknown session |
| GET `/api/sessions/{id}/rollback-plan?at_seq=N` | - | 200 `{changes: FileChange[]}`, no side effects | 400 not a point or no checkpoint |
| POST `/api/sessions/{id}/rollback` | `{at_seq, text?}` | 201 `{session, changes, started}` | 400 not a point, no checkpoint, or `text` at a point without `needs_message`; 409 a live run on the same workdir |
| POST `/api/solve` | `{text, workdir, planner_model?, judge?, allow_mcp?, allow_net?, parallel?}` (`parallel` 1..=8, default 1, else 400, also on `/message`; ADR-0026) (grants: lists of `server/tool` and hosts, default empty, malformed = 400; also on `/message`) (`judge`: `jev`\|`model`\|`none`; default `jev` with `JEV_API_KEY`, else `model`) | 201 `{request}`; runs `aos_kernel::LocalKernel::solve` in the background; stop via `/api/sessions/{request}/stop`; approvals carry the request id as `session`; unconfined verify commands that are not provably reversible appear as tool `verify`, input `{command}` (`aos-verify` card) | 400 empty text, bad workdir, db inside workdir, unknown planner model |
| GET `/api/requests` | - | 200 `[{id, text, status, verified, cost, started_at_unix_ms}]`, newest first, request sessions only (`status` as in the outcome; `cost` integer micro-USD); a request live in this process shows its in-memory status | 500 on log error |
| GET `/api/requests/{id}` | - | 200 `aos_kernel::SolveOutcome`: `{request, status, nodes: [{id, title, passed, replaced, attempts: [{session, model, effort, passed, cost, reason}]}], verified, cost, detail}`; in-memory while the request is live in this process, else rebuilt from the event log, so it survives a restart (`aos_kernel::outcome_from_events`); a request without `run_ended` that is not live reads `failed` with detail `interrupted` | 404 unknown id, or a session whose first event is not `request_received` |
| POST `/api/requests/{id}/message` | `{text, planner_model?, judge?, router?, parallel?}` | 202 `{request}`; a follow-up round (`LocalKernel::follow_up`, ADR-0021) in the background, registered live like `/api/solve`, so `GET /api/requests/{id}` and the stream show it; the outcome keeps earlier rounds' nodes (unpassed ones `replaced`) (test: tests/ui.rs::follow_up_message_runs_a_new_round_of_an_ended_request) | 400 empty text or no logged workdir; 404 unknown request; 409 live in this process or log not ending in `run_ended` (test: tests/ui.rs::follow_up_message_refused_while_the_request_runs) |
| GET `/api/kb?workdir=D`<br>GET `/api/kb/search?workdir=D&q=T&limit=N`<br>GET `/api/kb/entry?workdir=D&id=I` | `workdir` required, must canonicalize to an existing directory that does not contain the db; `q` required; `limit` default 10, at most 100 | 200 `{learned_dir, entries: [{id, type, root: "repo"\|"learned", status, last_verified, summary, tags}]}` (repo first, then by id); 200 `[{id, root, summary, score}]`; 200 `{id, root, path, markdown}` (the file's full text). Read-only (2026-12-13, M5 part E; tests: tests/ui.rs::kb_routes_list_search_and_show_entries, kb_routes_reject_bad_workdir_and_unknown_ids, kb_routes_need_the_token_and_are_read_only) | 400 missing or bad `workdir`, `q` or `id`, or db inside workdir; 404 unknown entry id |

Defaults: `max_turns` 30, `max_output_tokens` 16000, `model` = first served of `ui.rs::MODELS` (sonnet, opus, haiku). `effort`: `low|medium|high|xhigh|max` or absent. Whitespace-only text is empty.

## Session `state`
`SessionSummary`: `{session, task, model, workdir, started_at_unix_ms, last_seq, cost_micro_usd, state, parent}`.
`parent` is the fork's source session or null; `cost_micro_usd` sums `model_responded.spend.cost`.

- `running` or `awaiting_approval`: a run is live in this server process (awaiting when an approval is pending). Not persisted; after a restart nothing is live.
- Otherwise from the last event: `run_ended` maps `completed`, `turn_limit`, `budget_exceeded`, `rate_limited`, `model_stopped`, `cancelled` to themselves; `error` and unknown reasons to `error`.
- Otherwise `interrupted` (crash, or no `run_ended` at the end). A fresh fork shows `interrupted` (inferred from `ui.rs::summarize`).

| State | resume | message | stop | approve/deny | rollback |
|---|---|---|---|---|---|
| running, awaiting_approval | 409 | 409 | yes | yes (awaiting only) | 409 if same workdir |
| completed | 409 | yes if `needs_message` | - | - | yes |
| turn_limit, rate_limited, cancelled, error, model_stopped, interrupted | yes, unless `needs_message` (then 409) | yes if `needs_message` | - | - | yes |
| budget_exceeded | 409 while prior spend exceeds the cap | yes if `needs_message` | - | - | yes |

`needs_message` = no tool call pending and the conversation ends with an assistant message; then only `message` continues (`tests/ui.rs::follow_up_continues_completed_session`).

## Events
`Event`: `{session, seq, at_unix_ms, node, kind}`. `seq` starts at 0 and rises by 1; events are never edited (`crates/aos-core/src/event.rs::Event`).
`node` is null for runs from the page (inferred: `ui.rs` never sets it). `kind` is internally tagged by `type` (snake_case); values below are serde shapes, ids and numbers illustrative.

- `session_started`: `{"type":"session_started","task":"fix the test","model":{"provider":"anthropic","model":"claude-sonnet-5-5"},"effort":"high","workdir":"/abs/path","tools":["bash","read_file"],"max_output_tokens":16000}`. Once; `effort` may be null.
- `run_started`: `{"type":"run_started","max_turns":30,"resumed":false}`. One per invocation; `resumed` false only on the first.
- `model_responded`: `{"type":"model_responded","turn":1,"message":{"role":"assistant","parts":[...]},"stop":"tool_use","spend":{"cost":1234,"input_tokens":900,"cache_write_tokens":0,"cache_read_tokens":0,"output_tokens":80},"cost_known":true}`.
  - `cost` is integer micro-USD (1234 = $0.001234), per response, not cumulative. `cost_known: false` means no price, not zero.
  - `stop`: `end_turn`, `tool_use`, `max_tokens`, `refusal`, or `other`.
  - `message.parts[]` by `type`: `text {text}`; `tool_call {id, name, input}`; `tool_result {call_id, content: [parts], is_error}`; `opaque {model, raw}` (thinking blocks: replayed, not for display); anything else `unknown` (`crates/aos-model/src/chat.rs::Part`).
- `tool_started`: `{"type":"tool_started","call_id":"c1","name":"bash","input":{"command":"ls"}}`. Logged before the tool runs. `call_id` is unique per session.
- `tool_approval`: `{"type":"tool_approval","call_id":"c2","approved":true}` plus an optional `reason` (omitted when empty; `granted by --allow-mcp` for owner-granted MCP tools). For irreversible calls and MCP tools. MCP tools are named `mcp__<server>__<tool>`; their outputs may contain `[redacted:<VAR>]`. Order: `tool_started`, `tool_approval`, `shell_executed`, `tool_finished`.
- `decided`: `{"type":"decided","question":"accept-1","backend":"jev:jev-1.14.0","value":{"kind":"yes","value":true},"probability":0.91,"cost":3}`. One per judge question, in the request session with `node` set, right before that attempt's `verified`. `probability` is P(yes); `cost` in micro-USD.
- `shell_executed`: `{"type":"shell_executed","call_id":"c2","record":{"command":"mkdir out","cwd":".","exit_code":0,"stdout":"","stderr":"","duration_ms":4,"timed_out":false,"risk":"reversible","reason":"writes stay inside the workdir; the checkpoint after the call can undo them"}}`. Logged right before the matching `tool_finished`; not a rollback point. Output may end in `[truncated N bytes]`. `exit_code` is null on timeout or signal.
- `tool_finished`: `{"type":"tool_finished","call_id":"c1","content":"exit code: 0\nstdout:\n...","is_error":false}`. Exactly one per `call_id`. A denied or failed call has `is_error: true`; the run goes on.
- `capability_denied`: `{"type":"capability_denied","call_id":"c3","tool":"write_file","reason":"outside this node's write scope: src/b.rs; allowed: src/a.rs"}`. Solve only (ADR-0024): in attempt sessions between `tool_started` and that call's `tool_finished` (same text, `is_error: true`; no approval, no checkpoint); in the request session (`node` set) with `call_id` `attempt`, `tool` `scope_check` when the post-attempt check reverted out-of-scope writes.
- `checkpoint`: `{"type":"checkpoint","after_seq":7,"commit":"<hex>"}`. Workdir snapshot after each non-read-only call that ran.
- `user_message`: `{"type":"user_message","text":"also add a test"}`.
- `forked`: `{"type":"forked","parent":"<session id>","at_seq":12,"checkpoint":"<hex>","undo":"<hex>"}`. Last event of a rollback's new session (`seq = at_seq + 1`). `checkpoint` and `undo` may be null.
- `run_ended`: `{"type":"run_ended","reason":"turn_limit","detail":null}`. Last event of an invocation. `reason`: `completed` (end-of-turn stop), `turn_limit`, `budget_exceeded`, `rate_limited` (resumable), `model_stopped` (e.g. refusal), `error` (`detail` says why), `cancelled` (resumable), or unknown. `detail` is never cut and never holds secrets.
- Solve request sessions (id = request id) hold `request_received {request, text, workdir}` (`workdir` empty in old logs), per follow-up round `follow_up_received {text}` then the same sequence again, `planned {nodes: [{id, title}], cost, replan, accepted}` (after each plan and re-plan), then per attempt `node_routed {choice}`, `decided`, in parallel mode `node_merged {files}` (repo-relative paths the passed attempt's patch changed in the workdir; ADR-0026; attempts of different nodes interleave), `verified {passed, reason}` and `attempt_recorded {session, model, effort, passed, cost, reason}` (all with `node` set), then `run_ended`; attempt sessions are `<request>-<node>-<n>`, plus `<request>-<node>-<n>-w<k>` when a distributed worker restarted a lost attempt; distributed attempt sessions end with `attempt_reported {key, report}` (the worker's report incl. hex patch; ADR-0029) after their `run_ended`. `model_called` is never written.
- Unknown `type` deserializes to `Unknown` and loses its payload (`event.rs::tests::unknown_event_kind_deserializes`); render it by its `type` string (API output inferred as `{"type":"unknown"}`).

## Rollback points and rollback
`RollbackPoint`: `{"seq": 12, "checkpoint": "<hex>" | null, "needs_message": false}` (`crates/aos-harness/src/rollback.rs::RollbackPoint`).

- A point is a seq after `run_started`, `run_ended`, `checkpoint`, `user_message`, a `model_responded` without tool calls, or a `tool_finished` that closes its tool group. Never inside a pending group
  (`rollback.rs::rollback_points`; test: `src/rollback.rs::tests::no_point_inside_pending_group`).
- `checkpoint` is the commit of the latest `checkpoint` with `after_seq <= seq`; null (logs from before checkpoints) cannot be rolled back.
- `FileChange` (plan and rollback `changes`): `{"path": "src/a.rs", "kind": "modified", "added": 3, "removed": 1}`.
  `kind`: `added`, `modified`, `deleted`, `conflict`, or unknown. `added`/`removed` are line counts, null for binary or conflict.

Rollback (`ui.rs::rollback`) to `at_seq`: 409 if a live run has the workdir; restore the workdir to the
point's checkpoint (shadow git repo under `<db dir>/checkpoints/`; the workdir's `.git` is untouched);
create a new session = copy of the parent's events `seq <= at_seq` + `forked` at `at_seq + 1`
(parent unchanged); with `text` (needs_message points only) it continues at once (`started: true`).

## Approvals
`PendingApproval`: `{"session": "...", "call_id": "c2", "tool": "bash", "input": {"command": "..."}, "risk": "irreversible", "reason": "path outside the workdir: /etc/x"}` (`ui/approvals.rs::PendingApproval`; `risk` is `aos_tools::Risk`: `read_only`, `reversible`, `irreversible`).

- Only calls whose risk is Irreversible reach the page (`agent.rs::execute_started`). Default bwrap without network makes bash Reversible: no prompt.
- Bash risk is per call (ADR-0017): unconfined bash the classifier can prove reversible runs without a prompt; the rest waits. `reason` names the reason, e.g. `not in the reversible list: git`, `path outside the workdir: <arg>`, `variable assignment`, `command substitution`.
- An entry lives only while its approval waits; a second decision is 404.
- Stop on a waiting run denies the call unexecuted (`CANCELLED_BEFORE_APPROVAL`).
- `ShellExecuted.record.risk` shows how a run was classified: `read_only` ("read-only commands"), `reversible` (writes inside the workdir, or "sandboxed" under bwrap). Irreversible calls that ran were approved.

## Polling (what the current page does)
- Config: `GET /api/config` at load, retried every 2 s on error; a 401 ends the retry loop. Session list: `GET /api/sessions` every 2000 ms.
- Selected session: `GET events?from=0` on select, then every 700 ms `GET events?from=<last seq + 1>`, merged by seq; no requests while not `running`/`awaiting_approval` except one catch-up after a state change. While live, `GET /api/approvals` each tick. Polling errors are silent except 401 (token rejected toast); action errors show their message.
- Routing view: header button "Routing" (toggles to "Sessions") replaces the workspace with the buckets and picks tables from `GET /api/stats`, fetched once when the view opens, no interval (`ui/src/features/routing/RoutingView.tsx`). Costs in USD, pass rate in %, sorted by kind then complexity; empty text "No observations yet" (2026-12-09, M4 part E).
- Requests view: sidebar section "Requests" above "Sessions": `GET /api/requests` polled every 2000 ms and refreshed with the session list and after a solve is submitted (`ui/src/features/sessions/useRequests.ts`). Row: status tag, request text (one line, ellipsis), cost, relative start time. Clicking a row selects the session with the request id, so the existing views show the request session's events; `SolveOutcomeBar` (from `GET /api/requests/{id}`) shows status, verified, total cost, detail, and per node the title, pass state and attempts (model/effort, passed, cost, reason). Clicking an attempt opens its session `<request>-<node>-<n>`.
