import { useState } from "react";
import type { RollbackPoint, SessionEvent } from "../../api/types";
import type { TimelineNode } from "../../domain/sessionTree";
import { EventLogPane } from "./EventLogPane";
import { FollowUpForm } from "./FollowUpForm";
import { InspectorPane } from "./InspectorPane";
import styles from "./DetailPanel.module.scss";

interface DetailPanelProps {
  node: TimelineNode | null;
  events: SessionEvent[];
  rollbackPoint: RollbackPoint | null;
  canFollowUp: boolean;
  sending: boolean;
  onRequestRollback: (point: RollbackPoint) => void;
  onSendMessage: (text: string) => void;
}

export function DetailPanel({
  node,
  events,
  rollbackPoint,
  canFollowUp,
  sending,
  onRequestRollback,
  onSendMessage,
}: DetailPanelProps) {
  const [tab, setTab] = useState<"inspect" | "log">("inspect");

  return (
    <section className={styles.panel}>
      <div className={styles.tabs}>
        <button
          type="button"
          className={`${styles.tab} ${tab === "inspect" ? styles.active : ""}`}
          onClick={() => setTab("inspect")}
        >
          Inspector
        </button>
        <button
          type="button"
          className={`${styles.tab} ${tab === "log" ? styles.active : ""}`}
          onClick={() => setTab("log")}
        >
          Event Log ({events.length})
        </button>
      </div>

      {tab === "inspect" ? (
        <InspectorPane
          node={node}
          rollbackPoint={rollbackPoint}
          onRequestRollback={onRequestRollback}
        />
      ) : (
        <EventLogPane events={events} />
      )}

      <FollowUpForm enabled={canFollowUp} sending={sending} onSend={onSendMessage} />
    </section>
  );
}
