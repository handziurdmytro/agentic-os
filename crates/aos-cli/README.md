# aos-cli

`aos` runs one agent session on one model against a working directory, logs every event to
SQLite, prints per-turn spend and the remaining budget, and stops cleanly when the budget runs out.

## Commands

```
aos run <TASK> --workdir <DIR> [--model claude-sonnet-5-5] [--effort low|medium|high|xhigh|max]
        [--max-turns 30] [--max-output-tokens 16000] [--db PATH] [--session ID]
        [--sandbox bwrap|none] [--ro-path PATH]... [--network]
aos resume <SESSION> [--max-turns 30] [--db PATH] [--sandbox bwrap|none] [--ro-path PATH]... [--network]
aos events <SESSION> [--db PATH]
```

## Sandbox modes

| Mode | Effect on `bash` | Risk |
|---|---|---|
| `--sandbox bwrap` (default) | Runs under bubblewrap: writes only inside the workdir, no HOME, no network. | Reversible: runs without approval. |
| `--sandbox bwrap --network` | Same, with network access. | Irreversible: approval per call (denied when non-interactive). |
| `--sandbox none` | Runs in place, unconfined. | Irreversible: bash needs approval for every call. |

If bubblewrap is unavailable the run fails before the session is created (exit 2) with
`bubblewrap unavailable: <reason>; rerun with --sandbox none (every bash call will then need
approval)`. There is no silent fallback to unconfined.

Toolchain caveat: the sandbox sees only a minimal system view, so tools installed elsewhere (for
example `~/.cargo`, `~/.rustup`, an nvm directory) are missing. Expose them read-only with
`--ro-path <DIR>` (repeatable). The sandbox choice is not logged, so `resume` takes the same
`--sandbox/--ro-path/--network` flags.

## Environment

| Variable | Meaning |
|---|---|
| `ANTHROPIC_API_KEY` | API key; read only by the Anthropic adapter, required for `run` and `resume`. |
| `AOS_MAX_SPEND_USD` | Spend cap per run in USD (default 5.00). |
| `AOS_MAX_REQUESTS_PER_MINUTE` | Request rate cap (default 30). |
| `XDG_STATE_HOME`, `HOME` | Locate the default event database. |

## Event database

Default: `$XDG_STATE_HOME/aos/events.db`, else `$HOME/.local/state/aos/events.db`. A `--db` path
inside the workdir is refused so the agent's `bash` cannot tamper with the log.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Completed |
| 1 | Error (run error, store, provider) |
| 2 | Configuration error (bad workdir, db inside workdir, unknown model, missing key, bad limit) |
| 3 | Budget exceeded (also when `resume` finds the budget already used up) |
| 4 | Turn limit reached |
| 5 | Rate limited |
| 6 | Model stopped (for example a refusal) |

## Resume

`aos resume <SESSION>` continues an unfinished session from its log. A tool call that was started
but has no result is never re-run; the model is told it was interrupted. The session's earlier
spend is charged to the new ledger before any model call, so a crash and resume cannot reset the
cap. If that spend alone exceeds the cap, `resume` prints that the budget is exhausted and exits 3.

## Approvals

Irreversible tool calls (for example `bash` without confinement) ask on the terminal and need `y`
or `yes`. When stdin or stderr is not a terminal, every such call is denied. There is no
auto-approve flag.
