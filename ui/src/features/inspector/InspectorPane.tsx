import type { RollbackPoint } from "../../api/types";
import type { TimelineNode } from "../../domain/sessionTree";
import { formatDuration, formatMicroUsd, formatTime, formatTokens } from "../../domain/format";
import styles from "./InspectorPane.module.scss";

interface InspectorPaneProps {
  node: TimelineNode | null;
  rollbackPoint: RollbackPoint | null;
  onRequestRollback: (point: RollbackPoint) => void;
}

function NodeMetadata({ node }: { node: TimelineNode }) {
  const first = node.events[0];
  return (
    <dl className={styles.grid}>
      <dt>seq</dt>
      <dd>{node.seqStart === node.seqEnd ? `#${node.seqStart}` : `#${node.seqStart}–#${node.seqEnd}`}</dd>
      <dt>time</dt>
      <dd>{first ? formatTime(first.at_unix_ms) : "—"}</dd>
      {node.outputTokens > 0 && (
        <>
          <dt>tokens</dt>
          <dd>
            in {formatTokens(node.inputTokens)} · out {formatTokens(node.outputTokens)} · cache r{" "}
            {formatTokens(node.cacheReadTokens)} / w {formatTokens(node.cacheWriteTokens)}
          </dd>
        </>
      )}
      {node.costMicroUsd > 0 && (
        <>
          <dt>cost</dt>
          <dd>{formatMicroUsd(node.costMicroUsd)}</dd>
        </>
      )}
      {node.shell && (
        <>
          <dt>command</dt>
          <dd>$ {node.shell.command}</dd>
          <dt>shell</dt>
          <dd>
            {node.shell.risk} · exit {node.shell.exit_code ?? "—"} ·{" "}
            {formatDuration(node.shell.duration_ms)}
          </dd>
          <dt>reason</dt>
          <dd>{node.shell.reason}</dd>
        </>
      )}
    </dl>
  );
}

export function InspectorPane({ node, rollbackPoint, onRequestRollback }: InspectorPaneProps) {
  if (!node) {
    return (
      <div className={styles.pane}>
        <div className={styles.empty}>Click any node in the graph or stream to inspect it.</div>
      </div>
    );
  }

  const canRollback = Boolean(rollbackPoint && rollbackPoint.checkpoint !== null);

  return (
    <div className={styles.pane}>
      <div className={styles.head}>
        <h3 className={styles.title}>{node.title}</h3>
        {canRollback && rollbackPoint && (
          <button type="button" className={styles.btn} onClick={() => onRequestRollback(rollbackPoint)}>
            ◆ Rollback to #{rollbackPoint.seq}
          </button>
        )}
      </div>

      <NodeMetadata node={node} />

      {node.shell?.stdout && (
        <div className={styles.block}>
          <div className={styles.blockTitle}>stdout</div>
          <pre className={styles.pre}>{node.shell.stdout}</pre>
        </div>
      )}

      {node.shell?.stderr && (
        <div className={styles.block}>
          <div className={styles.blockTitle}>stderr</div>
          <pre className={styles.pre}>{node.shell.stderr}</pre>
        </div>
      )}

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
