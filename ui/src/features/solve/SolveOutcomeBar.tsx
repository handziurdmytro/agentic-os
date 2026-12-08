import type { SolveOutcome } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { formatMicroUsd, stateLabel, stateTone } from "../../domain/format";
import styles from "./SolveOutcomeBar.module.scss";

interface SolveOutcomeBarProps {
  outcome: SolveOutcome | null;
  onSelectSession: (session: string) => void;
}

export function SolveOutcomeBar({ outcome, onSelectSession }: SolveOutcomeBarProps) {
  if (!outcome) {
    return null;
  }

  return (
    <section className={styles.panel} aria-label="Solve plan">
      <div className={styles.summary}>
        <StatusTag tone={stateTone(outcome.status)} label={`solve: ${stateLabel(outcome.status)}`} />
        <span>
          total cost: <code>{formatMicroUsd(outcome.cost)}</code>
        </span>
      </div>
      {outcome.nodes.length > 0 && (
        <div className={styles.nodes}>
          {outcome.nodes.map((node) => (
            <div
              key={`${node.id}-${node.replaced ? "old" : "live"}`}
              className={`${styles.node} ${node.replaced ? styles.replaced : ""}`}
            >
              <span>{node.id}</span>
              <StatusTag tone={node.passed ? "ok" : "muted"} label={node.passed ? "pass" : "open"} />
              {node.attempts.map((a, idx) => (
                <button
                  key={a.session}
                  type="button"
                  className={styles.attemptBtn}
                  onClick={() => onSelectSession(a.session)}
                >
                  #{idx + 1}
                </button>
              ))}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}
