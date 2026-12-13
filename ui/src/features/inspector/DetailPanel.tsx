import { useState } from "react";
import type { RollbackPoint, SessionEvent } from "../../api/types";
import type { TimelineNode } from "../../domain/sessionTree";
import { EventLogPane } from "./EventLogPane";
import { InspectorPane } from "./InspectorPane";
import styles from "./DetailPanel.module.scss";

interface DetailPanelProps {
  node: TimelineNode | null;
  events: SessionEvent[];
  rollbackPoint: RollbackPoint | null;
  onRequestRollback: (point: RollbackPoint) => void;
}

export function DetailPanel({
  node,
  events,
  rollbackPoint,
  onRequestRollback,
}: DetailPanelProps) {
  const [tab, setTab] = useState<"inspect" | "log">("inspect");

  return (
    <aside className={styles.panel} aria-label="Developer inspector">
      <div className={styles.tabs}>
        <button
          type="button"
          className={`${styles.tab} ${tab === "inspect" ? styles.active : ""}`}
          onClick={() => setTab("inspect")}
        >
          State Inspector
        </button>
        <button
          type="button"
          className={`${styles.tab} ${tab === "log" ? styles.active : ""}`}
          onClick={() => setTab("log")}
        >
          Logs &amp; Shell ({events.length})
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
    </aside>
  );
}
