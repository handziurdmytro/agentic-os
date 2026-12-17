import type { AttemptResult, SolveOutcome } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { formatMicroUsd, stateLabel, stateTone } from "../../domain/format";
import styles from "./SolveOutcomeBar.module.scss";

interface SolveOutcomeBarProps {
  outcome: SolveOutcome | null;
  offline?: boolean;
  onSelectSession: (session: string) => void;
}

function tierOf(model: string): string {
  const match = /(haiku|sonnet|opus|fable)/.exec(model);
  return match?.[1] ?? "other";
}

function AttemptChip({ attempt, onOpen }: { attempt: AttemptResult; onOpen: () => void }) {
  const tier = tierOf(attempt.model);
  const label = `${tier}${attempt.effort ? `/${attempt.effort}` : ""}`;
  return (
    <button
      type="button"
      className={`${styles.chip} ${styles[tier] ?? ""} ${attempt.passed ? "" : styles.failed}`}
      title={`${attempt.model} · ${attempt.passed ? "passed" : "failed"}${attempt.reason ? ` · ${attempt.reason}` : ""} · open attempt`}
      onClick={onOpen}
    >
      <span className={styles.mark}>{attempt.passed ? "✓" : "✗"}</span>
      {label}
      <span className={styles.chipCost}>{formatMicroUsd(attempt.cost)}</span>
    </button>
  );
}

export function SolveOutcomeBar({ outcome, offline = false, onSelectSession }: SolveOutcomeBarProps) {
  if (!outcome) {
    return null;
  }
  const live = outcome.nodes.filter((n) => !n.replaced);
  const passed = live.filter((n) => n.passed).length;

  return (
    <section className={styles.panel} aria-label="Solve plan">
      <div className={styles.summary}>
        <div className={styles.summaryLeft}>
          <span className={styles.heading}>Plan</span>
          <span className={styles.count}>{passed} / {live.length} nodes verified</span>
          <StatusTag
            tone={stateTone(outcome.status)}
            label={stateLabel(outcome.status)}
            pulse={!offline && (outcome.status === "running" || outcome.status === "planning")}
          />
        </div>
        <span className={styles.total}>
          total <code>{formatMicroUsd(outcome.cost)}</code>
        </span>
      </div>
      {outcome.detail && <div className={styles.detail}>{outcome.detail}</div>}
      {outcome.nodes.length > 0 && (
        <ol className={styles.nodes}>
          {outcome.nodes.map((node, idx) => (
            <li
              key={`${node.id}-${node.replaced ? "old" : "live"}`}
              className={`${styles.node} ${node.passed ? styles.nodePassed : ""} ${node.replaced ? styles.replaced : ""}`}
            >
              <div className={styles.nodeHead}>
                <span className={styles.step}>{idx + 1}</span>
                <span className={styles.nodeId}>{node.id}</span>
                <StatusTag tone={node.passed ? "ok" : "muted"} label={node.passed ? "pass" : "open"} />
              </div>
              <div className={styles.nodeTitle} title={node.title}>{node.title}</div>
              <div className={styles.ladder}>
                {node.attempts.length === 0 && <span className={styles.waiting}>waiting</span>}
                {node.attempts.map((a) => (
                  <AttemptChip key={a.session} attempt={a} onOpen={() => onSelectSession(a.session)} />
                ))}
              </div>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}
