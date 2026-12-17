import { useEffect, useRef } from "react";
import type { RollbackPoint } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { ThinkingIndicator } from "../../components/ThinkingIndicator/ThinkingIndicator";
import type { LiveActivity } from "../../domain/activity";
import { formatDuration, formatMicroUsd, formatTokens } from "../../domain/format";
import type { TimelineNode } from "../../domain/sessionTree";
import styles from "./ConversationStream.module.scss";

interface ConversationStreamProps {
  nodes: TimelineNode[];
  rollbackPoints: RollbackPoint[];
  selectedNodeId: string | null;
  activity: LiveActivity | null;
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

function isActiveToolNode(node: TimelineNode, activity: LiveActivity | null): boolean {
  if (!activity || activity.kind === "offline") {
    return false;
  }
  return (node.kind === "shell" || node.kind === "tool") && node.status === "running";
}

interface StreamCardProps {
  node: TimelineNode;
  rollback: RollbackPoint | undefined;
  selected: boolean;
  pulsing: boolean;
  onSelect: (id: string) => void;
  onRollback: (point: RollbackPoint) => void;
}

function StreamCard({ node, rollback, selected, pulsing, onSelect, onRollback }: StreamCardProps) {
  const canRollback = Boolean(rollback && rollback.checkpoint !== null);
  const cardClass = [
    styles.card,
    node.kind === "prompt" ? styles.prompt : "",
    node.kind === "shell" || node.kind === "tool" ? styles.shellCard : "",
    selected ? styles.selected : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <article className={cardClass} onClick={() => onSelect(node.id)}>
      <div className={styles.meta}>
        <div className={styles.metaLeft}>
          <span className={styles.role}>{node.title}</span>
          <StatusTag
            tone={toneOf(node.status)}
            label={node.shell ? node.shell.risk : node.kind}
            pulse={pulsing}
          />
        </div>
        <div className={styles.metaRight}>
          {node.outputTokens > 0 && (
            <span>
              {formatTokens(node.inputTokens)}→{formatTokens(node.outputTokens)} tok
            </span>
          )}
          {node.costMicroUsd > 0 && <span>{formatMicroUsd(node.costMicroUsd)}</span>}
          <span>#{node.seqStart}</span>
          {canRollback && rollback && (
            <button
              type="button"
              className={styles.rollbackBtn}
              onClick={(e) => {
                e.stopPropagation();
                onRollback(rollback);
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
}

export function ConversationStream({
  nodes,
  rollbackPoints,
  selectedNodeId,
  activity,
  onSelect,
  onRollback,
}: ConversationStreamProps) {
  const streamRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);

  useEffect(() => {
    const el = streamRef.current;
    if (el && stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [nodes.length, activity?.label]);

  function handleScroll(): void {
    const el = streamRef.current;
    if (!el) {
      return;
    }
    stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  }

  if (nodes.length === 0 && !activity) {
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
    <div
      ref={streamRef}
      className={styles.stream}
      aria-label="Session conversation"
      onScroll={handleScroll}
    >
      {nodes.map((node) => (
        <StreamCard
          key={node.id}
          node={node}
          rollback={bySeq.get(node.seqEnd)}
          selected={node.id === selectedNodeId}
          pulsing={isActiveToolNode(node, activity)}
          onSelect={onSelect}
          onRollback={onRollback}
        />
      ))}
      {activity && <ThinkingIndicator activity={activity} variant="card" />}
    </div>
  );
}
