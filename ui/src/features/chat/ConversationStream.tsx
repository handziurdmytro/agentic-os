import type { RollbackPoint } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { formatDuration, formatMicroUsd, formatTokens } from "../../domain/format";
import type { TimelineNode } from "../../domain/sessionTree";
import styles from "./ConversationStream.module.scss";

interface ConversationStreamProps {
  nodes: TimelineNode[];
  rollbackPoints: RollbackPoint[];
  selectedNodeId: string | null;
  onSelect: (id: string) => void;
  onRollback: (point: RollbackPoint) => void;
}

function ShellBody({ node }: { node: TimelineNode }) {
  const sh = node.shell;
  if (!sh) {
    return (
      <>
        <pre className={styles.cmd}>{node.title}</pre>
        {node.toolOutput && <pre className={styles.output}>{node.toolOutput}</pre>}
      </>
    );
  }
  return (
    <>
      <pre className={styles.cmd}>$ {sh.command}</pre>
      <div className={styles.meta}>
        <span>cwd: {sh.cwd} · {sh.reason}</span>
        <span>
          exit {sh.timed_out ? "timeout" : (sh.exit_code ?? "signal")} · {formatDuration(sh.duration_ms)}
        </span>
      </div>
      {sh.stdout && <pre className={styles.output}>{sh.stdout}</pre>}
      {sh.stderr && <pre className={`${styles.output} ${styles.stderr}`}>{sh.stderr}</pre>}
    </>
  );
}

function NodeBody({ node }: { node: TimelineNode }) {
  if (node.kind === "shell") {
    return <ShellBody node={node} />;
  }
  if (node.kind === "tool") {
    return (
      <>
        <pre className={styles.cmd}>{node.toolName}: {node.subtitle}</pre>
        {node.toolOutput && <pre className={styles.output}>{node.toolOutput}</pre>}
      </>
    );
  }
  if (node.text) {
    return <p className={styles.body}>{node.text}</p>;
  }
  return node.subtitle ? <p className={styles.body}>{node.subtitle}</p> : null;
}

function toneOf(status: TimelineNode["status"]): "ok" | "info" | "warn" | "err" | "muted" {
  return status === "running" ? "info" : status;
}

export function ConversationStream({
  nodes,
  rollbackPoints,
  selectedNodeId,
  onSelect,
  onRollback,
}: ConversationStreamProps) {
  if (nodes.length === 0) {
    return (
      <div className={styles.stream}>
        <div className={styles.empty}>
          <h2 className={styles.emptyTitle}>Start a session</h2>
          <p>
            Choose a working directory below and send your first prompt. Each session tracks its
            own interactive state graph, token usage, shell calls, and rollback checkpoints.
          </p>
        </div>
      </div>
    );
  }

  const bySeq = new Map(rollbackPoints.map((p) => [p.seq, p]));

  return (
    <div className={styles.stream} aria-label="Session conversation">
      {nodes.map((node) => {
        const rb = bySeq.get(node.seqEnd);
        const canRollback = Boolean(rb && rb.checkpoint !== null);
        const isSelected = node.id === selectedNodeId;
        const cardClass = [
          styles.card,
          node.kind === "prompt" ? styles.prompt : "",
          node.kind === "shell" || node.kind === "tool" ? styles.shellCard : "",
          isSelected ? styles.selected : "",
        ]
          .filter(Boolean)
          .join(" ");

        return (
          <article key={node.id} className={cardClass} onClick={() => onSelect(node.id)}>
            <div className={styles.meta}>
              <div className={styles.metaLeft}>
                <span className={styles.role}>{node.title}</span>
                <StatusTag tone={toneOf(node.status)} label={node.shell ? node.shell.risk : node.kind} />
              </div>
              <div className={styles.metaRight}>
                {node.outputTokens > 0 && (
                  <span>
                    {formatTokens(node.inputTokens)}→{formatTokens(node.outputTokens)} tok
                  </span>
                )}
                {node.costMicroUsd > 0 && <span>{formatMicroUsd(node.costMicroUsd)}</span>}
                <span>#{node.seqStart}</span>
                {canRollback && rb && (
                  <button
                    type="button"
                    className={styles.rollbackBtn}
                    onClick={(e) => {
                      e.stopPropagation();
                      onRollback(rb);
                    }}
                  >
                    ◆ Rollback
                  </button>
                )}
              </div>
            </div>
            <NodeBody node={node} />
          </article>
        );
      })}
    </div>
  );
}
