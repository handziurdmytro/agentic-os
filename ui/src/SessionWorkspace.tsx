import { useMemo, useState } from "react";
import type {
  PendingApproval,
  RollbackPoint,
  RunRequestPayload,
  SessionEvent,
  SessionSummary,
  SolveOutcome,
  SolveRequestPayload,
  UiConfig,
} from "./api/types";
import { LIVE_STATES } from "./api/types";
import { deriveActivity } from "./domain/activity";
import { buildTimeline } from "./domain/sessionTree";
import { ApprovalBanner } from "./features/approvals/ApprovalBanner";
import { ConversationStream } from "./features/chat/ConversationStream";
import { PromptComposer } from "./features/composer/PromptComposer";
import { ExecutionGraph } from "./features/graph/ExecutionGraph";
import { DetailPanel } from "./features/inspector/DetailPanel";
import { SolveOutcomeBar } from "./features/solve/SolveOutcomeBar";
import { ReplayBar } from "./features/timeline/ReplayBar";
import styles from "./App.module.scss";

interface SessionWorkspaceProps {
  config: UiConfig | null;
  offline: boolean;
  localFileName: string | null;
  activeSession: SessionSummary | null;
  recentDirs: string[];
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
  onStartRun: (payload: RunRequestPayload) => Promise<boolean>;
  onStartSolve: (payload: SolveRequestPayload) => Promise<boolean>;
  onSendMessage: (text: string) => void;
  onStop: () => void;
  onResume: () => void;
  onDecideApproval: (item: PendingApproval, approved: boolean) => void;
  onRequestRollback: (point: RollbackPoint) => void;
  onSeek: (pos: number) => void;
  onTogglePlay: () => void;
}

function deriveSelection(
  nodes: ReturnType<typeof buildTimeline>,
  selectedNodeId: string | null,
  rollbackPoints: RollbackPoint[],
  props: Pick<SessionWorkspaceProps, "localFileName" | "activeSession">,
) {
  const activeNode = nodes.find((n) => n.id === selectedNodeId) ?? nodes.at(-1) ?? null;
  const activeRollback = activeNode
    ? (rollbackPoints.find((p) => p.seq === activeNode.seqEnd) ?? null)
    : null;
  const canFollowUp =
    !props.localFileName &&
    props.activeSession !== null &&
    !LIVE_STATES.has(props.activeSession.state) &&
    Boolean(rollbackPoints.at(-1)?.needs_message);
  return { activeNode, activeRollback, canFollowUp };
}

function computeLiveActivity(
  props: Pick<SessionWorkspaceProps, "localFileName" | "activeSession" | "allEvents" | "solveOutcome" | "offline">,
  nodes: ReturnType<typeof buildTimeline>,
) {
  if (props.localFileName) {
    return null;
  }
  return deriveActivity({
    session: props.activeSession,
    events: props.allEvents,
    nodes,
    solveOutcome: props.solveOutcome,
    offline: props.offline,
  });
}

export function SessionWorkspace(props: SessionWorkspaceProps) {
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const visible = useMemo(
    () => props.allEvents.slice(0, props.cursor),
    [props.allEvents, props.cursor],
  );
  const nodes = useMemo(() => buildTimeline(visible), [visible]);
  const liveActivity = useMemo(() => computeLiveActivity(props, nodes), [props, nodes]);
  const streamActivity = props.cursor >= props.allEvents.length ? liveActivity : null;
  const { activeNode, activeRollback, canFollowUp } = deriveSelection(
    nodes,
    selectedNodeId,
    props.rollbackPoints,
    props,
  );

  return (
    <main className={styles.main}>
      {props.localFileName && (
        <div className={styles.fileBanner}>
          <span>Viewing local file: {props.localFileName}</span>
          <button type="button" className={styles.clearBtn} onClick={props.onClearLocalFile}>
            Back to server
          </button>
        </div>
      )}

      <ApprovalBanner approvals={props.approvals} busyCallId={props.busyCallId} onDecide={props.onDecideApproval} />
      <SolveOutcomeBar outcome={props.solveOutcome} offline={props.offline} onSelectSession={props.onSelectSession} />

      {nodes.length > 0 && (
        <ExecutionGraph
          nodes={nodes}
          rollbackPoints={props.rollbackPoints}
          selectedNodeId={activeNode?.id ?? null}
          activity={streamActivity}
          onSelect={setSelectedNodeId}
        />
      )}

      <div className={styles.split}>
        <section className={styles.left}>
          <ConversationStream
            nodes={nodes}
            rollbackPoints={props.rollbackPoints}
            selectedNodeId={activeNode?.id ?? null}
            activity={streamActivity}
            onSelect={setSelectedNodeId}
            onRollback={props.onRequestRollback}
          />
          {!props.localFileName && (
            <PromptComposer
              config={props.config}
              activeSession={props.activeSession}
              activity={liveActivity}
              recentDirs={props.recentDirs}
              canFollowUp={canFollowUp}
              submitting={props.submitting}
              onStartRun={props.onStartRun}
              onStartSolve={props.onStartSolve}
              onSendMessage={props.onSendMessage}
              onStop={props.onStop}
              onResume={props.onResume}
            />
          )}
        </section>

        <DetailPanel
          node={activeNode}
          events={visible}
          rollbackPoint={activeRollback}
          onRequestRollback={props.onRequestRollback}
        />
      </div>

      {props.allEvents.length > 0 && (
        <ReplayBar
          total={props.allEvents.length}
          cursor={props.cursor}
          playing={props.playing}
          onSeek={props.onSeek}
          onTogglePlay={props.onTogglePlay}
        />
      )}
    </main>
  );
}
