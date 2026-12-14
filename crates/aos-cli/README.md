# aos-cli

`aos` runs one agent session on one model against a working directory, logs every event to
SQLite, prints per-turn spend and the remaining budget, and stops cleanly when the budget runs out.

## Commands

```
aos run <TASK> --workdir <DIR> [--model claude-sonnet-5-5] [--effort low|medium|high|xhigh|max]
        [--max-turns 30] [--max-output-tokens 16000] [--db PATH] [--session ID]
        [--sandbox bwrap|none] [--ro-path PATH]... [--network] [--allow-cmd PREFIX]...
        [--mcp-config PATH]
aos resume <SESSION> [--max-turns 30] [--db PATH] [--sandbox bwrap|none] [--ro-path PATH]...
        [--network] [--allow-cmd PREFIX]... [--mcp-config PATH]
aos events <SESSION> [--db PATH]
aos stats [--db PATH] [--json]
aos stats import <DB>... [--db PATH]
aos kb list [--json] [--workdir DIR] [--db PATH]
aos kb search <QUERY> [--limit 10] [--json] [--workdir DIR] [--db PATH]
aos kb show <ID> [--workdir DIR] [--db PATH]
aos kb path [--workdir DIR] [--db PATH]
aos solve <REQUEST> --workdir <DIR> [--planner-model ID] [--judge jev|model|none] [--router policy|stats] [--no-context] [--no-librarian] [--db PATH]
        [--sandbox bwrap|none] [--ro-path PATH]... [--network] [--allow-cmd PREFIX]...
        [--allow-mcp SERVER/TOOL]... [--allow-net HOST]... [--mcp-config PATH] [--parallel N]
        [--distributed --bus nats://HOST:4222|memory [--attempt-wait-secs 3600] [--gateway URL]]
aos worker --bus nats://HOST:4222 [--db PATH|postgres://...] [--concurrency N] [--lease-secs 60]
        [--name NAME] [--judge jev|model|none] [--sandbox bwrap] [--ro-path PATH]... [--gateway URL]
aos gateway [--mcp-config PATH] [--listen 127.0.0.1:7878] [--allow-remote]
aos mcp list [--mcp-config PATH]
aos solve --follow-up <REQUEST_ID> <MESSAGE> [same options, no --workdir]
aos card run <T-NNNN> [--workdir REPO] [--respect-tier] [--allow-replan] [--budget-usd USD]
        [--judge jev|model|none] [--router policy|stats] [--no-context] [--no-librarian] [--db PATH]
        [--sandbox bwrap|none] [--ro-path PATH]... [--network] [--allow-cmd PREFIX]...
        [--sandbox-env NAME=VALUE]... [--mcp-config PATH] [--request ID] [--parallel N]
aos backlog run [--workdir REPO] [--milestone M] [--cards T-0001,T-0002] [--max-cards N]
        [--parallel N] [--respect-tier] [--allow-replan] [--budget-usd USD] [--dry-run]
        [same judge, router, context, sandbox, --sandbox-env, --db, --request options as card run]
```

## aos solve

`--router stats` (the default) reads the routing observations in the event database and, for a
bucket (node kind, complexity, rung) with at least 20 of them, picks the rung with the lowest
expected cost per verified node; 5% of nodes go one rung lower to keep learning. Without enough
data it routes like `--router policy`, which uses the complexity table only.

Plans the request into 1 to 8 verifiable nodes (planner: `claude-opus-5-5` at high effort by
default; `--planner-model claude-sonnet-5-5` runs at medium), then runs the ready nodes one by one
in the same workdir. Each node attempt is a fresh agent session on a routed rung (complexity 1
haiku/low, 2 haiku/high, 3 sonnet/medium, 4 opus/medium, 5 opus/high; +1 for high risk; models
the provider lacks are skipped upward). After each attempt the node's verify commands run with
`sh -c` from the workdir, in the same sandbox as bash, 300 s each; the node passes only if all
exit 0. Without confinement (`--sandbox none` or `--network`) each verify command is classified
like unconfined bash (ADR-0017, honouring `--allow-cmd`): read-only and reversible ones run, the
rest ask for approval as tool `verify` (terminal, or the page under `aos ui`); a denied or
unapprovable command is not run and fails the node with `verify command needs approval: <reason>`.
When every command passed, a judge asks one yes/no question per acceptance criterion (evidence: the
goal, the command output tails, `git status` and `git diff`), all at once; the node passes only if
every P(yes) is at least 0.5, and a judge error fails it. `--judge jev` uses Jev (needs
`JEV_API_KEY`), `--judge model` uses `claude-haiku-5-5` at low effort, `--judge none` skips it; the
default is `jev` when `JEV_API_KEY` is set, else `model`. High-risk nodes are always judged by
`claude-sonnet-5-5` at medium effort. Judge costs count toward the attempt. A failure retries one rung up with the failure reason, at most 2 escalations; a node that
still fails triggers one re-plan of the remaining work, and a second exhausted node stops the
request. One spend ledger (`AOS_MAX_SPEND_USD`) covers the planner and every attempt.

Output: the plan, one line per attempt (`node <id> [<model>/<effort>] PASS|FAIL cost $...`), then
`<status>: verified n/m, total cost $..., request <id>`. The request's own events
(`request_received`, `node_routed`, `decided` per judge question, `verified`, `run_ended`) are logged under the request id;
attempt sessions are `<request>-<node>-<n>` (`aos events` reads both). Exit 0 iff every node
verified; 3 when the budget ran out; 130 on Ctrl-C; 1 otherwise.

### Context packs

Before every attempt (escalations and follow-up rounds included) the task gets a context section,
placed after the overall request and before the node text: knowledge-base entries (the node's
`kb_refs`, then up to 3 search hits for its title and goal) and the files the planner listed for the
node, whole or, when a file does not fit, as numbered slices of ±20 lines around identifiers from
the goal and acceptance criteria. The budget is in tokens counted with the API's count_tokens (free
but rate-limited; never estimated): haiku 8000, sonnet 16000, opus 24000, fable 32000. Each attempt
logs `context_assembled {items: [{source, tokens}], tokens, budget, error}`; if counting fails the
attempt runs without context and the event carries the error.

The knowledge base is `<workdir>/kb` (read-only; ignored with a printed note when it does not
parse) plus a writable per-project KB in the state directory next to the event database:
`<db dir>/kb/<basename>-<8 hex of sha256(canonical workdir)>`, created on first use. AOS never
writes into the repository's `kb/`.

`--no-context` (or `"context": false` in the `POST /api/solve` and follow-up bodies) runs every
attempt without a pack, for A/B comparisons of cost per verified task (ADR-0022).

### Reading the knowledge base

`aos kb` shows what the context packs draw on, for the project in `--workdir` (default the current
directory): the repository's `kb/` (root `repo`, read-only) and the learned KB (root `learned`).
`aos kb list` prints id, type, root, status, last_verified and a summary cut to 80 characters,
repo entries first; `--json` prints `{learned_dir, entries}`. `aos kb search <QUERY>` prints the best
`--limit` hits (default 10) with score and root. `aos kb show <ID>` prints the entry's file path and its
full markdown. `aos kb path` prints the learned KB directory, so you can open or edit its files;
nothing under `aos kb` writes. A project without learned entries prints a "no learned entries" line.
`aos ui` serves the same data at `GET /api/kb`, `/api/kb/search` and `/api/kb/entry`.

### Lessons (librarian)

When a round (a solve or a follow-up) ends verified or failed and one of its nodes had a failed
attempt, one structured-output call to Claude Haiku reads the request, each node's attempts (tier,
effort, pass/fail, verify failure reasons cut to 1500 chars) and the top 3 KB hits per node title,
and proposes at most two lessons. Each is checked against the KB: an exact title match, or (with a
judge) a yes/no question to the judge whether the top search hit already states it, drops the lesson
unless the model named that entry in `update_of`, in which case a dated `**Seen again:**` line is
appended (if the entry stays within 30 lines). New lessons become gotcha entries
(`gotchas/<slug>.md`, `confidence: inferred`) in the writable per-project KB, where the next
attempts' context packs find them. The round logs `lessons_recorded {written, updated, dropped,
cost, error}` before `run_ended`; its cost counts toward the request. It is skipped on cancel and on
budget stops, and when the worst-case call does not fit the remaining budget (logged as an error
starting `skipped:`); an error never changes the request outcome.

Lessons need the context pack: `--no-context` turns them off too. `--no-librarian` (or
`"librarian": false` in the `POST /api/solve` and follow-up bodies; default true) keeps the packs
and records no lessons.

### Follow-ups

`aos solve --follow-up <REQUEST_ID> "<message>"` continues an ended request (its log ends with
`run_ended`; a running or interrupted one is refused) in the same request session and the same
workdir, read from `request_received.workdir` (requests logged before that field: the first
attempt session's `session_started.workdir`); `--workdir` is not accepted. It logs
`follow_up_received {text}`, charges the earlier rounds' cost to the new ledger before any model
call (if that alone exceeds `AOS_MAX_SPEND_USD` the round ends `budget_exceeded`), and plans a new
round from the original request, the earlier follow-ups, the earlier nodes with their pass state,
and the message. New node ids must differ from every earlier id and may depend only on earlier
nodes that passed; anything else is an invalid plan. Earlier nodes that did not pass are marked
`replaced`; the round then runs, escalates and re-plans like a first round and ends with its own
`run_ended`. The outcome lists all rounds; `verified` means every node that is not replaced passed.
Output lists only the new round's plan and attempts; the summary counts all rounds (ADR-0021).

### Write scopes and grants

The planner may give each node up to 8 `write` globs (repository-relative; `*` stays inside one
path segment, `**` spans segments, a trailing `/**` matches only paths below the directory). Each
attempt of that node runs with those globs as its write capabilities (ADR-0024, proposed), and the
task text lists them:

- `write_file` or `edit_file` on a path outside every glob is not run and not asked about: the
  agent gets the error `outside this node's write scope: <path>; allowed: <globs>`, the attempt
  session logs `capability_denied {call_id, tool, reason}`, and the solve output prints
  `  capability denied: <tool>: <reason>`.
- Under bubblewrap (the default, no `--network`) `bash` runs as before. After the attempt, if the
  workdir is a git repository, the kernel compares `git status` (and the content of files that
  were already dirty) with a snapshot taken right before the attempt; every path the attempt
  changed outside the globs is reverted (earlier local edits are kept), the attempt fails with
  `the attempt wrote outside this node's write scope: <paths>; allowed: <globs>; those changes were
  reverted` and escalates, and the request session logs `capability_denied` with tool
  `scope_check`. Gitignored paths and workdirs that are not git repositories are not checked.
- Unconfined `bash` (`--sandbox none` or `--network`): a call whose writes the shell classifier
  proves land inside the globs runs as before; one that writes outside, or whose writes are
  unknown (including `--allow-cmd` prefixes), needs approval with that reason. Without a terminal
  (or an open `aos ui` page) that is a denial. The kernel's verify commands and `cargo fmt` step
  are not tool calls and are not affected.
- A node with no `write` globs keeps today's behaviour: writes anywhere inside the workdir.
  `aos run` and the single-session API never restrict writes.

`--allow-mcp SERVER/TOOL` (repeatable; TOOL `*` = every tool of the server) and `--allow-net HOST`
(repeatable) grant those capabilities to every node of the request; `POST /api/solve` and the
follow-up body take the same lists as `allow_mcp` and `allow_net`. A malformed value is exit 2 or
HTTP 400. MCP grants are enforced (next section); `--allow-net` is carried into each attempt but
not enforced yet. Grants are not logged, so a follow-up must pass them again.

### Parallel nodes

`--parallel N` (1 to 8, default 1; `parallel` in the `POST /api/solve` and follow-up bodies, out of
range = exit 2 or HTTP 400) runs up to N ready nodes at once (ADR-0026, proposed). With the default
1 nothing changes: nodes run one at a time in the workdir.

- N > 1 needs the workdir to be the top level of a git repository; otherwise the request runs
  sequentially.
- Two nodes run at the same time only if their `write` globs cannot overlap. A node without
  `write` globs runs alone. Ties go to the planner's order.
- Each attempt runs in its own detached git worktree under `<db dir>/worktrees/<request>/`, made
  from a snapshot of the workdir as it is at that moment (uncommitted and untracked files
  included, gitignored files not). Your branch, HEAD, index and refs are never changed.
- When an attempt passes verification, its changes are applied to the workdir with `git apply`
  (no commit, nothing staged), one node at a time. If the patch does not apply (for example you
  edited the same file meanwhile), the attempt fails with `merge conflict: <files>` and the node
  retries from a fresh snapshot. The request log shows each applied patch as `node_merged`.
- Worktrees are removed after every attempt, on failure and on cancel too; leftovers of a crashed
  run are removed by the next parallel solve.
- Cost: gitignored build output such as `target/` is not copied, so every worktree builds from
  scratch with its own target directory. N parallel cargo builds need about N times the disk and
  memory of one; keep the default on small machines.

### Distributed solve and workers

`aos solve --distributed --bus <URL>` plans and routes as usual but does not run attempts itself:
each attempt is published as a job on the bus and run by an `aos worker` (ADR-0029, proposed).

- Coordinator and workers must see the same repository path (same host or a shared filesystem)
  and the same event database (`--db postgres://...` for several hosts; a SQLite path works on one
  host). The workdir must be the top level of a git repository.
- Every attempt runs in a fresh worktree made from a snapshot of the workdir (as in parallel
  mode); the worker verifies it, sends back the patch, and the coordinator applies it to the
  workdir. `--parallel N` still decides how many nodes are in flight at once.
- Workers use their own `ANTHROPIC_API_KEY` and spend cap (`AOS_MAX_SPEND_USD`). Each job also
  carries the attempt's own cap; a worker stops the attempt when it is reached.
- The coordinator reserves each attempt's cap on the request budget while the job is out and
  settles it to the reported cost. If no result arrives within `--attempt-wait-secs` (default
  3600), the attempt fails and the reservation stays charged.
- A worker extends its job lease every third of `--lease-secs` (default 60). If a worker dies, the
  job is redelivered after the lease to another worker, which resumes the dead worker's agent
  session in its leftover worktree (same host), or starts the attempt again in a new session
  `<session>-w<n>` and marks the old one `worker lost`.
- A finished job delivered twice is not run again: the worker finds the stored report in the log
  and sends it back.
- Needs `--sandbox bwrap` without `--network` on both sides (workers run unattended; every
  approval is denied). `--allow-mcp` needs `--gateway URL` (next section).
- The NATS bus needs a build with `cargo build -p aos-cli --features nats` (off by default to keep
  the binary lean). `--bus memory` runs one in-process worker per `--parallel` and is refused by
  `aos worker`.
- Worker worktrees live in `<state dir>/jobs/<request>/<node>-<attempt>`; the state dir is the
  `--db` directory, or the default state directory for a Postgres `--db`.

## Running a task card

`aos card run T-0075` runs one card from `tasks/` the way `/aos-run` does in Claude Code, but on
AOS itself (ADR-0031, proposed). `--workdir` defaults to the git top level of the current
directory.

1. Checks, before any model call: the card exists, `scripts/task.sh validate T-0075` passes (when
   the script exists), the card is not `done` and every dep is `done`. A failure exits 2 and
   changes nothing.
2. The card becomes one node: goal plus why, acceptance, verify, kb_refs, risk, complexity, and
   `scope.write` plus `tasks/**` and `kb/**`; `context_budget_tokens` caps the context pack. No
   planner call: the card is the plan. `--allow-replan` lets the planner re-plan after the ladder
   is exhausted; without it the run ends there.
3. Routing: AOS picks the rung itself and the card's `tier`/`effort`/`advisor` are ignored.
   `--respect-tier` makes them a floor for the first rung (the cheapest usable rung of that tier
   at or above that effort). The report and the output say which one applied.
4. The status is `in_progress` during the run. Afterwards AOS appends one `attempts[]` entry per
   attempt (`scripts/task.sh attempt`, tier from the model), sets `done` when verified or
   `blocked` when the ladder is exhausted (a budget stop or Ctrl-C restores the old status),
   writes `tasks/reports/T-0075.md` from the template (attempts, costs, verify output tails,
   `git diff --stat`, lessons the librarian recorded) and appends one row per attempt to
   `kb/routing/log.jsonl` with `"runner":"aos"`. It never commits: review the diff and commit.

`--sandbox-env NAME=VALUE` (repeatable) passes a variable to every command in the sandbox, bash
and verify alike. Names that look like secrets (`*KEY*`, `*TOKEN*`, `*SECRET*`, `*PASSWORD*`,
`ANTHROPIC_*`, `JEV_*`, `AOS_GATEWAY_*`) and the ones the sandbox sets itself (`PATH`, `HOME`,
`CARGO_HOME`, ...) are refused. Card runs default to `CARGO_BUILD_JOBS=2`: a workspace build with
the default job count ran this machine out of memory. `--budget-usd` sets the spend cap for this
run instead of `AOS_MAX_SPEND_USD`.

Example, self-hosting with the repository's own gate:

```
AOS_MAX_SPEND_USD=2 aos card run T-0075 --sandbox bwrap --judge model
```

## Running the backlog

`aos backlog run` runs every ready `todo` card of `tasks/` as one task graph (ADR-0031, Backlog
section, proposed). Nothing is committed.

1. Selection: `todo` cards, optionally only `--milestone M`, only `--cards A,B` and at most
   `--max-cards N` (the first N in dependency order). A card is kept when each dep is `done` or
   is itself selected; the others are listed as skipped with the reason (`dep T-0003 is blocked
   and not selected`, `over --max-cards 2`, ...). The selection is validated with
   `scripts/task.sh validate`; an unknown dep or a dependency cycle exits 2 before any model call.
2. `--dry-run` prints the order, the deps inside the selection, the tier floor of each card with
   `--respect-tier`, the waves (cards of a wave may run at once) with the pairs whose write scopes
   overlap, and the skipped cards. It builds no provider, calls no model and changes no file.
3. The run is one request: node ids are card ids, node deps are the card deps inside the
   selection, the cards are the plan (no planner call unless `--allow-replan`), routing as in
   `card run` (`--respect-tier` gives every card its own floor).
4. A card whose ladder is exhausted is `blocked`; its dependants stay `todo` and are listed as
   skipped; independent cards keep running. `--budget-usd` caps the whole backlog: on a budget
   stop the running cards end as usual and the untouched ones stay `todo`.
5. Bookkeeping is exactly that of `card run` (status, attempts, report, routing rows), done by AOS
   when each card's node ends, one card at a time. The report's Changes section lists only the
   changed paths inside that card's own write scope.
6. `--parallel N` runs up to N cards at once in git worktrees (see Parallel nodes). Every card
   carries `tasks/**` and `kb/**` in its write scope for bookkeeping; the overlap check ignores
   these two globs here, so cards with disjoint own scopes run together. The agent is told not to
   touch cards, reports or `kb/`; a lane patch that does anyway fails to apply like any conflict.

The output ends with a table (card, status, attempts, cost, note) and the total cost of the
request. Exit 0 when every selected card is done, 3 on a budget stop, 130 on Ctrl-C, else 1.

```
aos backlog run --milestone M8 --dry-run
AOS_MAX_SPEND_USD=5 aos backlog run --milestone M8 --parallel 2 --judge model
```

## MCP servers

`aos run`, `resume`, `ui` and `solve` add the tools of the MCP servers in `--mcp-config PATH`
(default `$XDG_CONFIG_HOME/aos/mcp.toml`, else `~/.config/aos/mcp.toml`, used only when the file
exists; an explicit path that is missing or invalid is exit 2). Example:

```toml
[servers.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/srv/data"]
env = ["PATH", "HOME"]
cwd = "/srv"
trust_read_only_hint = true
timeout_secs = 60

[servers.remote]
url = "http://127.0.0.1:8931/mcp"

[servers.github]
command = "github-mcp-server"
args = ["stdio"]
env = ["PATH"]

[servers.github.auth]
secret_env = ["GITHUB_TOKEN"]

[servers.hosted]
url = "https://mcp.example.com/mcp"

[servers.hosted.auth]
token_env = "HOSTED_MCP_TOKEN"
header = "Authorization"
scheme = "Bearer"
```

- Server names match `^[a-zA-Z0-9_-]{1,32}$`; set either `command` (stdio, with optional `args`,
  `env` variable names whose values are copied from aos's environment, and `cwd`) or `url`
  (streamable HTTP). `trust_read_only_hint` defaults to false, `timeout_secs` (per
  request) to 60. A stdio server starts with an empty environment plus the listed variables;
  list `PATH` if the server starts other programs. Provider keys (`ANTHROPIC_API_KEY`,
  `JEV_API_KEY`) are refused.
- Each tool becomes `mcp__<server>__<tool>`; tools whose names contain other characters, exceed 64
  characters or collide are skipped with a warning. Results are the text content (other content as
  `[<type> content omitted]`), capped at 64 KiB. A timeout or a server that exits becomes an error
  result for the model, never a crash; an exited server stays down until aos restarts.
- Credentials (`[servers.<name>.auth]`) name environment variables, never values. A url server
  sends `<header>: <scheme> <token>` on every request (`header` defaults to `Authorization`,
  `scheme` to `Bearer`, `scheme = ""` sends the bare token); a command server gets the
  `secret_env` variables in its environment. Names match `^[A-Z_][A-Z0-9_]*$`, provider keys are
  refused and a name must not also be in `env`. A variable that is unset, or a value shorter than
  8 bytes, makes only that server fail to connect, naming the variable. Every text the server
  sends back (results, errors, tool descriptions and schemas) has the token replaced by
  `[redacted:<VAR>]` (also its URL-encoded and base64 forms) before aos logs it or the model sees
  it.
- In `aos solve` an MCP tool also refuses a call itself, before sending anything, when the node
  was not granted it with `--allow-mcp`.
- Risk: every MCP tool is irreversible (needs approval) unless `trust_read_only_hint = true` and
  the tool declares `readOnlyHint: true`.
- Servers connect once per process; a server that fails is reported on stderr and skipped.
- `aos run`, `resume` and `aos ui` offer every tool. `aos solve` offers each attempt only the
  tools granted with `--allow-mcp SERVER/TOOL` (or `SERVER/*`), and runs those calls without asking:
  the attempt log shows `tool_approval` with `reason: "granted by --allow-mcp"`.
- A session that used MCP tools resumes only with the same tool set, so pass the same config.
- `aos mcp list` connects to every server and prints `<server>: ok, N tools` with one line per
  tool (`<tool>  <risk>  <aos name>`), or `<server>: error: ...`, then skipped-tool warnings; it
  exits 1 if any server failed.

## Running distributed locally

`scripts/infra.sh up` starts NATS and Postgres from `deploy/compose.yaml` on 127.0.0.1 (ports 54222
and 55442), waits until both are healthy and writes the URLs to `.aos/infra.env` (mode 600, the
Postgres URL carries a generated password; `scripts/infra.sh urls` prints them masked). The workers
must see the repo at the same absolute path as the coordinator.

```
scripts/infra.sh up
set -a; . .aos/infra.env; set +a
aos gateway --mcp-config mcp.json &
aos worker --bus "$AOS_TEST_NATS_URL" --db "$AOS_TEST_PG_URL" --name w1 --gateway http://127.0.0.1:7878 &
aos worker --bus "$AOS_TEST_NATS_URL" --db "$AOS_TEST_PG_URL" --name w2 --gateway http://127.0.0.1:7878 &
aos solve "add a health endpoint" --workdir "$PWD" --db "$AOS_TEST_PG_URL" --distributed --bus "$AOS_TEST_NATS_URL" --gateway http://127.0.0.1:7878
scripts/infra.sh test
scripts/infra.sh down
```

`scripts/infra.sh test` runs the gated live tests (bus, store, distributed kernel) against the stack;
`down` removes the containers and their volumes.

## MCP in distributed mode

Workers never hold MCP secrets. One `aos gateway` process holds them and serves the granted tools
over HTTP; every call carries a short-lived session token that the coordinator signs per attempt.

```
export AOS_GATEWAY_KEY=$(openssl rand -hex 32)       # same value for the gateway and the coordinator
aos gateway --mcp-config ~/.config/aos/mcp.toml       # listens on 127.0.0.1:7878
aos worker --bus nats://HOST:4222 --db postgres://... --gateway http://127.0.0.1:7878
aos solve "..." --workdir . --distributed --bus nats://HOST:4222 \
    --gateway http://127.0.0.1:7878 --allow-mcp github/search_code
```

- The gateway connects every server of its config once, with the secrets from its own environment
  (`[servers.<name>.auth]`, as above), and redacts them from everything it returns.
- `AOS_GATEWAY_KEY` (at least 32 bytes) is needed by the gateway and the coordinator, not by
  workers. Without it, or with a shorter value, both refuse to start (exit 2).
- The coordinator issues one token per attempt: the request, node, attempt and the `--allow-mcp`
  grants, signed with HMAC-SHA256 and valid for `--attempt-wait-secs`. Attempts without MCP grants
  get no token. The token travels in the job on the bus; it is never written to the event log.
- A worker started with `--gateway URL` lists the token's tools at the start of each attempt
  (`GET /v1/tools`) and calls them with `POST /v1/call`; the attempt log shows them as
  `mcp__<server>__<tool>` with `tool_approval` `granted by --allow-mcp`, as in local mode. A
  job with a token on a worker without `--gateway` fails with a reason naming `--gateway`.
- The gateway answers 401 for a missing, forged or expired token, 403 for a tool the token does
  not grant, 413 for a body over 1 MiB; the worker turns these into tool errors for the model.
  A lost connection or a 5xx is a tool error saying the call may or may not have taken effect.
- The gateway speaks plain HTTP and listens on loopback only; `--listen 0.0.0.0:PORT` needs
  `--allow-remote` and belongs behind a TLS proxy. Tokens cannot be revoked or refreshed: an
  attempt that outlives `--attempt-wait-secs` loses MCP access (the coordinator has given up on it
  by then anyway).
- Without `--distributed`, `aos solve` keeps the in-process MCP client; `--gateway` is ignored
  there (clap requires `--distributed`).

## Sandbox modes

| Mode | Effect on `bash` | Risk |
|---|---|---|
| `--sandbox bwrap` (default) | Runs under bubblewrap: writes only inside the workdir, no HOME, no network. | Reversible: runs without approval. |
| `--sandbox bwrap --network` | Same, with network access. | Classified per call (below). |
| `--sandbox none` | Runs in place, unconfined. | Classified per call (below). |

### Per-call classification (unconfined bash)

Without confinement each command is classified before it runs. Read-only commands (`ls`, `cat`,
`grep`, `rg`, `find` without `-exec/-delete`, ...) and plain writes inside the workdir (`mkdir`,
`touch`, `cp`, `mv`, `rm`, or a `>`/`>>` redirect) run without approval; a checkpoint after each
such call can undo them. Every argument and `<` input of such a command (except the text arguments
of `echo`/`printf`) must stay inside the workdir, so reads elsewhere (`cat /etc/passwd`, `cat ../x`)
need approval too. Everything else needs approval: expansions (`$VAR`, `$(...)`, backticks, globs,
`~`), subshells, background jobs, `sudo`, `git` (its config can run programs; allow it with
`--allow-cmd "git status"` if you trust the repo), programs outside the list, paths outside the
workdir, under `.git`, through a symlink or gitignored (checkpoints skip ignored files). The approval prompt and `GET /api/approvals` carry the
reason. Every bash run is logged as a `shell_executed` event (command, exit code, stdout, stderr,
duration, risk, reason).

`--allow-cmd <PREFIX>` (repeatable, e.g. `--allow-cmd "cargo test"`) adds command prefixes that run
without approval; matching is by whole words, so `cargo test` does not match `cargo testx`.
Warning: these commands run unconfined with your user's rights and nothing checks what they do;
only list commands whose effects stay inside the workdir.

If bubblewrap is unavailable the run fails before the session is created (exit 2) with
`bubblewrap unavailable: <reason>; rerun with --sandbox none (every bash call will then need
approval)`. There is no silent fallback to unconfined.

Toolchain caveat: the sandbox sees only a minimal system view, so tools installed elsewhere (for
example `~/.cargo`, `~/.rustup`, an nvm directory) are missing. Expose them read-only with
`--ro-path <DIR>` (repeatable). The sandbox choice is not logged, so `resume` takes the same
`--sandbox/--ro-path/--network/--allow-cmd` flags.

## Environment

| Variable | Meaning |
|---|---|
| `ANTHROPIC_API_KEY` | API key; read only by the Anthropic adapter, required for `run`, `resume`, `solve` and `ui`. |
| `JEV_API_KEY` | Jev API key; read only by aos-jev. When set, `solve` judges with Jev by default. |
| `JEV_BASE_URL` | Jev endpoint (default https://api.typesafe.ai). |
| `AOS_MAX_SPEND_USD` | Spend cap per run or per solve request in USD (default 5.00). |
| `AOS_MAX_REQUESTS_PER_MINUTE` | Request rate cap (default 30). |
| `AOS_GATEWAY_KEY` | Session-token signing key (>= 32 bytes) shared by `aos gateway` and `aos solve --distributed --gateway`. |
| `XDG_STATE_HOME`, `HOME` | Locate the default event database. |

## Event database

Default: `$XDG_STATE_HOME/aos/events.db`, else `$HOME/.local/state/aos/events.db`. A `--db` path
inside the workdir is refused so the agent's `bash` cannot tamper with the log. `run`, `resume`,
`events`, `solve` and `ui` all use it, so real use accumulates routing telemetry in one place.

`--db` also takes a `postgres://` or `postgresql://` URL (ADR-0028) for `run`, `resume`, `events`,
`solve`, `ui`, `stats` and `worker`; the schema is created on first use. The password is never
printed: output shows `postgres://***@host/db`. With a Postgres `--db`, worktrees, checkpoints and
the learned knowledge base stay in the default state directory.

## Routing statistics

`aos stats [--db PATH] [--json]` prints a table of routing buckets (kind, complexity, rung, number of
attempts, pass rate, mean cost in USD) and, below it, the rung the statistical router would pick for
each (kind, complexity) with its source (`stats`, `pooled` or `policy`), expected cost and
observations; exploration is off in this view. `--json` prints the same data as JSON. An empty
database prints `no observations yet`. `aos ui` shows it under the "Routing" button.

`aos stats import <db>... [--db <main>]` copies request sessions with routing attempts from other
event databases (for example `evals/.tmp/*.db`) into the main one. Sessions already present are
skipped, so it can be rerun. Old attempts without a kind or complexity are kept as unknown.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Completed |
| 1 | Error (run error, store, provider) |
| 2 | Configuration error (bad workdir, db inside workdir, unknown model, missing key, bad limit, bad MCP config) |
| 3 | Budget exceeded (also when `resume` finds the budget already used up) |
| 4 | Turn limit reached |
| 5 | Rate limited |
| 6 | Model stopped (for example a refusal) |
| 130 | Cancelled by the user (the session can be resumed) |

## Resume

`aos resume <SESSION>` continues an unfinished session from its log. A tool call that was started
but has no result is never re-run; the model is told it was interrupted. The session's earlier
spend is charged to the new ledger before any model call, so a crash and resume cannot reset the
cap. If that spend alone exceeds the cap, `resume` prints that the budget is exhausted and exits 3.

## Approvals

Irreversible tool calls (for example unconfined `bash` that is not provably reversible) ask on the terminal and need `y`
or `yes`. When stdin or stderr is not a terminal, every such call is denied. There is no
auto-approve flag.

## aos ui

```
aos ui [--port 7700] [--db PATH] [--sandbox bwrap|none] [--ro-path PATH]... [--network]
       [--allow-cmd PREFIX]...
```

Serves a local control page (`ui/viewer.html`, embedded in the binary) and prints one line:
`aos ui: http://127.0.0.1:<port>/#token=<token>`. Open that address. From the page you start runs,
watch the state graph live, approve or deny irreversible tool calls, stop, resume, and roll back
files plus conversation to a checkpoint. `--port 0` picks a free port. The sandbox flags apply to
every run and resume started from the page. Ctrl-C cancels running sessions and exits.

Approvals only appear with `--sandbox none` or `--network`, and only for commands the per-call
classification cannot prove reversible: sandboxed bash without network runs without asking.

Security model: binds 127.0.0.1 only. The token is 16 random bytes from `/dev/urandom` (hex),
printed once; the page moves it from the URL into `sessionStorage`. Every request needs a `Host` of
`127.0.0.1:<port>` or `localhost:<port>` (403 otherwise, against DNS rebinding); a present `Origin`
must be `http://127.0.0.1:<port>` or `http://localhost:<port>` (403); every `/api/*` request needs
header `x-aos-token` (401). No CORS headers are sent. Errors are JSON `{"error": "..."}`.

Every run gets its own spend ledger (`AOS_MAX_SPEND_USD`) and git checkpoints of its workdir, kept
in a shadow repo under `<db dir>/checkpoints/`; the workdir's own `.git` is never touched.

| Method | Path | Effect |
|---|---|---|
| GET | `/` | The page (no token needed). |
| GET | `/api/config` | `{models, sandbox, network, db}` |
| GET | `/api/sessions` | Newest first: `{session, task, model, workdir, started_at_unix_ms, last_seq, cost_micro_usd, state, parent}` |
| GET | `/api/sessions/{id}/events?from=N` | Events with `seq >= N` |
| GET | `/api/sessions/{id}/stream?from=N` | SSE (`text/event-stream`): stored events with `seq >= N`, then new ones; messages `id: <seq>`, `event: event`, `data: <Event JSON>`; `: keepalive` every 15 s; `event: end` with `{"state"}` once the session is not live and nothing new arrived. `Last-Event-ID` resumes after that seq. Token header only; use `fetch()` with a stream reader, not `EventSource`. 404 for unknown sessions |
| POST | `/api/runs` | `{task, workdir, model?, effort?, max_turns?}` → 201 `{session}` |
| POST | `/api/sessions/{id}/stop` | 202; 409 when not running |
| POST | `/api/sessions/{id}/resume` | `{max_turns?}` → 202; 409 when running, completed, or waiting for a user message |
| POST | `/api/sessions/{id}/message` | `{text, max_turns?}` → 202 `{session}`; 409 when running; 400 on empty text or when the conversation does not end with an assistant message (tool calls pending, or it ends with tool results) |
| GET | `/api/approvals` | `[{session, call_id, tool, input, risk, reason}]` |
| POST | `/api/approvals/{session}/{call_id}` | `{approved}` → 204; 404 when nothing waits |
| GET | `/api/sessions/{id}/rollback-points` | `[{seq, checkpoint, needs_message}]` |
| GET | `/api/sessions/{id}/rollback-plan?at_seq=N` | 200 `{changes}` (no side effects); 400 when `N` is not a point or has no checkpoint |
| POST | `/api/sessions/{id}/rollback` | `{at_seq, text?}` → 201 `{session, changes, started}`; 400 when not a point, no checkpoint, or `text` at a point that does not need a message; 409 when a run is live on the workdir |
| POST | `/api/solve` | `{text, workdir, planner_model?, judge?, router?, context?, librarian?, allow_mcp?, allow_net?}` (`allow_mcp`: list of `server/tool`, `allow_net`: list of hosts, both default empty, see Write scopes and grants; `context`: default true, `false` = no context packs and no lessons; `librarian`: default true, `false` = no lessons; `judge`: `jev`, `model` or `none`, default as `aos solve`; `router`: `policy` or `stats`, default `stats`) → 201 `{request}`; runs like `aos solve` in the background; stop it with `POST /api/sessions/{request}/stop`; approvals appear under the request id |
| GET | `/api/stats` | `{buckets, picks}` as in `aos stats --json`; costs in micro-USD |
| POST | `/api/requests/{id}/message` | `{text, planner_model?, judge?, router?, context?, librarian?, allow_mcp?, allow_net?}` → 202 `{request}`; a follow-up round of an ended request, as `aos solve --follow-up`, in the background; `GET /api/requests/{id}` and the request session's stream show it live; 400 empty text, 404 unknown request, 409 while the request runs or when its log does not end with `run_ended` |
| GET | `/api/requests` | `[{id, text, status, verified, cost, started_at_unix_ms}]`, newest first, request sessions only |
| GET | `/api/requests/{id}` | The solve outcome so far: `{request, status, nodes: [{id, title, passed, replaced, attempts: [{session, model, effort, passed, cost, reason}]}], verified, cost, detail}`; `status` is `planning`, `running`, `verified`, `failed`, `budget_exceeded` or `cancelled`; rebuilt from the event log when the request is not live, so it survives a restart; 404 for unknown ids and non-request sessions |

`state` is one of `running`, `awaiting_approval`, `completed`, `turn_limit`, `budget_exceeded`,
`rate_limited`, `model_stopped`, `error`, `cancelled`, `interrupted`.

Follow-up: `message` appends a `user_message` event and continues the session like a resume, so a
completed session can go on. It is the only way forward when the conversation ends with an
assistant message (`resume` answers 409 then).

Rollback points: every seq after which no tool call is pending (after `run_started`, a
`tool_finished` that completes its group, a `model_responded` without tool calls, `run_ended`,
`user_message`, `checkpoint`). `checkpoint` is the snapshot with the largest `after_seq <= seq`
(`null` for logs from before checkpoints); `needs_message` says the conversation there ends with an
assistant message. Rollback needs no live run on the same workdir (409), restores the workdir to
the point's checkpoint (an undo commit is recorded), and creates a new session from the parent's
events `0..=at_seq` plus a `forked` event. With `text` (only at a `needs_message` point) the fork is
continued at once (`started: true`); otherwise resume it, or send a message if it needs one.
