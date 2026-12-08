import { useMemo, useState } from "react";
import type {
  PendingApproval,
  RollbackPoint,
  SessionEvent,
  SessionSummary,
  SolveOutcome,
} from "./api/types";
import { LIVE_STATES } from "./api/types";
import { buildTimeline, deriveMachineStage } from "./domain/sessionTree";
import { ApprovalBanner } from "./features/approvals/ApprovalBanner";
import { DetailPanel } from "./features/inspector/DetailPanel";
import { SolveOutcomeBar } from "./features/solve/SolveOutcomeBar";
import { ExecutionTree } from "./features/timeline/ExecutionTree";
import { ReplayBar } from "./features/timeline/ReplayBar";
import { StateMachine } from "./features/timeline/StateMachine";
import styles from "./App.module.scss";

interface SessionWorkspaceProps {
  localFileName: string | null;
  activeSession: SessionSummary | null;
  allEvents: SessionEvent[];
  cursor: number;
  playing: boolean;
  approvals: PendingApproval[];
  busyCallId: string | null;
  rollbackPoints: RollbackPoint[];
  solveOutcome: SolveOutcome | null;
  submitting: boolean;
  onClearLocalFile: () => void;
  onSelectSession: (id: string) => void;
  onDecideApproval: (item: PendingApproval, approved: boolean) => void;
  onRequestRollback: (point: RollbackPoint) => void;
  onSendMessage: (text: string) => void;
  onSeek: (pos: number) => void;
  onTogglePlay: () => void;
}

export function SessionWorkspace({
  localFileName,
  activeSession,
  allEvents,
  cursor,
  playing,
  approvals,
  busyCallId,
  rollbackPoints,
  solveOutcome,
  submitting,
  onClearLocalFile,
  onSelectSession,
  onDecideApproval,
  onRequestRollback,
  onSendMessage,
  onSeek,
  onTogglePlay,
}: SessionWorkspaceProps) {
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const visible = useMemo(() => allEvents.slice(0, cursor), [allEvents, cursor]);
  const nodes = useMemo(() => buildTimeline(visible), [visible]);
  const activeNode = nodes.find((n) => n.id === selectedNodeId) ?? nodes.at(-1) ?? null;
  const activeRollback = activeNode
    ? (rollbackPoints.find((p) => p.seq === activeNode.seqEnd) ?? null)
    : null;
  const canFollowUp =
    !localFileName &&
    activeSession !== null &&
    !LIVE_STATES.has(activeSession.state) &&
    Boolean(rollbackPoints.at(-1)?.needs_message);

  return (
    <main className={styles.main}>
      {localFileName && (
        <div className={styles.fileBanner}>
          <span>Viewing local file: {localFileName}</span>
          <button type="button" className={styles.clearBtn} onClick={onClearLocalFile}>
            Back to server
          </button>
        </div>
      )}
      <ApprovalBanner approvals={approvals} busyCallId={busyCallId} onDecide={onDecideApproval} />
      <SolveOutcomeBar outcome={solveOutcome} onSelectSession={onSelectSession} />
      <div className={styles.split}>
        <section className={styles.left}>
          <StateMachine stage={deriveMachineStage(visible)} />
          <ExecutionTree nodes={nodes} selectedNodeId={activeNode?.id ?? null} onSelect={setSelectedNodeId} />
        </section>
        <DetailPanel
          node={activeNode}
          events={visible}
          rollbackPoint={activeRollback}
          canFollowUp={canFollowUp}
          sending={submitting}
          onRequestRollback={onRequestRollback}
          onSendMessage={onSendMessage}
        />
      </div>
      <ReplayBar
        total={allEvents.length}
        cursor={cursor}
        playing={playing}
        onSeek={onSeek}
        onTogglePlay={onTogglePlay}
      />
    </main>
  );
}
