---
id: subagents-load-at-session-start
type: gotcha
title: New project subagents are not callable until a new session
summary: Agents added to .claude/agents/ mid-session are unknown to the Agent tool ('Agent type not found') until Claude Code restarts; restart, or run general-purpose with the role file.
tags: [gotcha, harness, claude-code, agents]
related: []
sources: [.claude/agents/aos-planner.md, .claude/skills/aos-plan/SKILL.md]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
**Symptom:** `Agent type 'aos-planner' not found. Available agents: claude, ... general-purpose, ...`
right after writing `.claude/agents/aos-planner.md` (observed 2026-11-29, Claude Code 2.1.332).

**Cause:** Claude Code loads project subagent definitions when a session starts.

**Fix:** start a new Claude Code session before `/aos-plan` or `/aos-run`.
In the same session, a general-purpose agent can be told to read the role file and act as it —
but then the frontmatter (model, effort, tools, Stop hook) is not applied: pass the model
explicitly and run the card's verify yourself.

**Detect earlier:** `/agents` lists the project agents at session start.
