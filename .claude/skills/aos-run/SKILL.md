---
name: aos-run
description: Execute one AOS task card end to end - implementer of the card's tier, independent review, escalation on FAIL, librarian on PASS, one commit. Use when the owner asks to run, execute or implement a card T-NNNN.
argument-hint: <T-NNNN>
---
# /aos-run <T-NNNN>

Ladder of implementers: `aos-impl-haiku` → `aos-impl-sonnet` → `aos-impl-opus`
(a `fable` card runs on `aos-impl-opus` and the owner is told the tier was capped).

1. `scripts/task.sh validate $ARGUMENTS` and `scripts/task.sh start $ARGUMENTS` (checks deps are
   done, sets `.aos/active-task`, snapshots dirty files for the scope check). Stop on failure.
2. tier := card `tier`. Loop, at most 3 attempts in total (the first + 2 retries):
   a. Delegate to `aos-impl-<tier>`: "Implement card <id>. Card: tasks/<id>.json." For a retry add
      the previous reviewer's Reasons and Fix hints verbatim, and the report path of the failed attempt.
   b. Delegate to `aos-reviewer`: "Review card <id>." (no implementation transcript — it must judge
      the repository alone).
   c. Record: `scripts/task.sh attempt <id> <tier> <effort> <advisor> <pass|fail> "<one-line reason>" tasks/reports/<id>.md`.
   d. PASS → go to 3. FAIL → tier := next rung up; if attempts are exhausted or no rung is left:
      `scripts/task.sh set-status <id> blocked`, `scripts/task.sh clear`, and hand the card plus the
      reviewer output to `aos-planner` for re-decomposition. Report to the owner. Stop.
3. Delegate to `aos-librarian`: "Card <id> passed review. Update kb/, journal and routing log."
4. `scripts/task.sh done <id>`, then `scripts/check.sh` and `scripts/kb-lint.sh`.
5. Commit only the card's changes: `git add` the paths in scope.write that changed, `tasks/`, `kb/`;
   message `<id>: <title>` (plus the attribution trailer in use). One commit per card.
6. Confirm `.aos/active-task` is gone; report the outcome, attempts and tiers used.

Never edit product code yourself in this skill; every change goes through an implementer.
