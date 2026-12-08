import type { SessionEvent } from "../../api/types";
import { summarizeEvent } from "../../domain/format";
import styles from "./EventLogPane.module.scss";

interface EventLogPaneProps {
  events: SessionEvent[];
}

export function EventLogPane({ events }: EventLogPaneProps) {
  return (
    <div className={styles.pane} aria-label="Raw event log">
      {events.map((ev) => (
        <div key={ev.seq} className={styles.row}>
          <span className={styles.seq}>#{ev.seq}</span>
          <span className={styles.type}>{ev.kind.type}</span>
          <span className={styles.summary}>{summarizeEvent(ev)}</span>
        </div>
      ))}
    </div>
  );
}
