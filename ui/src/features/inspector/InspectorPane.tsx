import type { RollbackPoint } from "../../api/types";
import type { TimelineNode } from "../../domain/sessionTree";
import { formatDuration, formatMicroUsd, formatTime } from "../../domain/format";
import styles from "./InspectorPane.module.scss";

interface InspectorPaneProps {
  node: TimelineNode | null;
  rollbackPoint: RollbackPoint | null;
  onRequestRollback: (point: RollbackPoint) => void;
}

export function InspectorPane({
  node,
  rollbackPoint,
  onRequestRollback,
}: InspectorPaneProps) {
  if (!node) {
    return (
      <div className={styles.pane}>
        <div className={styles.empty}>Select a timeline item to inspect its details.</div>
      </div>
    );
  }

  const first = node.events[0];
  const canRollback = Boolean(rollbackPoint && rollbackPoint.checkpoint !== null);

  return (
    <div className={styles.pane}>
      <div className={styles.head}>
        <h3 className={styles.title}>{node.title}</h3>
        {canRollback && rollbackPoint && (
          <button
            type="button"
            className={styles.btn}
            onClick={() => onRequestRollback(rollbackPoint)}
          >
            Rollback to #{rollbackPoint.seq}
          </button>
        )}
      </div>

      <dl className={styles.grid}>
        <dt>seq</dt>
        <dd>{node.seqStart === node.seqEnd ? `#${node.seqStart}` : `#${node.seqStart}–#${node.seqEnd}`}</dd>
        <dt>time</dt>
        <dd>{first ? formatTime(first.at_unix_ms) : "—"}</dd>
        {node.costMicroUsd > 0 && (
          <>
            <dt>cost</dt>
            <dd>{formatMicroUsd(node.costMicroUsd)}</dd>
          </>
        )}
        {node.shell && (
          <>
            <dt>shell risk</dt>
            <dd>
              {node.shell.risk} ({formatDuration(node.shell.duration_ms)})
            </dd>
            <dt>reason</dt>
            <dd>{node.shell.reason}</dd>
          </>
        )}
      </dl>

      {node.events.map((ev) => (
        <div key={ev.seq} className={styles.block}>
          <div className={styles.blockTitle}>
            #{ev.seq} · {ev.kind.type}
          </div>
          <pre className={styles.pre}>{JSON.stringify(ev.kind, null, 2)}</pre>
        </div>
      ))}
    </div>
  );
}
