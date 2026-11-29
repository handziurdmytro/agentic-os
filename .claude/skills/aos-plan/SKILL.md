---
name: aos-plan
description: Plan an intent into validated AOS task cards via the aos-planner subagent. Use when the owner asks to plan, decompose, or create cards/backlog for a milestone or feature.
argument-hint: <intent>
---
# /aos-plan <intent>

1. Delegate to the `aos-planner` subagent with the intent `$ARGUMENTS`, the current
   `scripts/task.sh status` output, and the next free card id. Do not write cards yourself.
2. When it returns, run deterministically:
   - `scripts/task.sh validate`
   - `scripts/task.sh conflicts`
   - `scripts/task.sh order`
3. If any fails, send the exact output back to the same planner (SendMessage) and repeat step 2.
   At most 3 rounds; then report the remaining problems to the owner.
4. Report to the owner: cards in execution waves (`task.sh order`), tier per card, and any open
   questions or proposed ADRs the planner raised.
