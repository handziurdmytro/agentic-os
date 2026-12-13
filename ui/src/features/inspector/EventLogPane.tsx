import { useState } from "react";
import type { SessionEvent } from "../../api/types";
import { formatDuration, summarizeEvent } from "../../domain/format";
import styles from "./EventLogPane.module.scss";

interface EventLogPaneProps {
  events: SessionEvent[];
}

type LogFilter = "all" | "shell" | "tools" | "model" | "errors";

const FILTERS: Array<{ id: LogFilter; label: string }> = [
  { id: "all", label: "All" },
  { id: "shell", label: "Shell" },
  { id: "tools", label: "Tools" },
  { id: "model", label: "Model" },
  { id: "errors", label: "Errors" },
];

const TOOL_TYPES = new Set(["tool_started", "tool_approval", "tool_finished", "shell_executed"]);
const MODEL_TYPES = new Set(["model_responded", "decided", "user_message"]);

function isShellEvent(ev: SessionEvent): boolean {
  const k = ev.kind;
  return k.type === "shell_executed" || (k.type === "tool_started" && (k.name === "bash" || k.name === "verify"));
}

function isErrorEvent(ev: SessionEvent): boolean {
  const k = ev.kind;
  if (k.type === "tool_finished") {
    return k.is_error;
  }
  if (k.type === "shell_executed") {
    return k.record.exit_code !== 0 || k.record.timed_out;
  }
  if (k.type === "verified") {
    return !k.passed;
  }
  return k.type === "run_ended" && k.reason === "error";
}

const FILTER_PREDICATES: Record<LogFilter, (ev: SessionEvent) => boolean> = {
  all: () => true,
  shell: isShellEvent,
  tools: (ev) => TOOL_TYPES.has(ev.kind.type),
  model: (ev) => MODEL_TYPES.has(ev.kind.type),
  errors: isErrorEvent,
};

function LogEntryDetails({ ev }: { ev: SessionEvent }) {
  if (ev.kind.type !== "shell_executed") {
    return <pre className={styles.out}>{JSON.stringify(ev.kind, null, 2)}</pre>;
  }
  const rec = ev.kind.record;
  return (
    <>
      <div className={styles.meta}>
        cwd: {rec.cwd} · {rec.reason}
      </div>
      {rec.stdout && <pre className={styles.out}>{rec.stdout}</pre>}
      {rec.stderr && <pre className={`${styles.out} ${styles.stderr}`}>{rec.stderr}</pre>}
    </>
  );
}

function LogEntryRow({
  ev,
  open,
  onToggle,
}: {
  ev: SessionEvent;
  open: boolean;
  onToggle: () => void;
}) {
  const isShell = ev.kind.type === "shell_executed";
  const typeClass = [
    styles.type,
    isShell ? styles.shellType : "",
    isErrorEvent(ev) ? styles.errType : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={`${styles.entry} ${isShell ? styles.shellEntry : ""}`} onClick={onToggle}>
      <div className={styles.head}>
        <span className={styles.seq}>#{ev.seq}</span>
        <span className={typeClass}>{isShell ? "$ shell" : ev.kind.type}</span>
        <span className={styles.summary}>
          {ev.kind.type === "shell_executed" ? ev.kind.record.command : summarizeEvent(ev)}
        </span>
        <span className={styles.meta}>
          {ev.kind.type === "shell_executed"
            ? `${ev.kind.record.risk} · exit ${ev.kind.record.exit_code ?? "—"} · ${formatDuration(ev.kind.record.duration_ms)}`
            : ""}
        </span>
      </div>
      {open && <LogEntryDetails ev={ev} />}
    </div>
  );
}

export function EventLogPane({ events }: EventLogPaneProps) {
  const [filter, setFilter] = useState<LogFilter>("all");
  const [expandedSeq, setExpandedSeq] = useState<number | null>(null);
  const filtered = events.filter(FILTER_PREDICATES[filter]);

  return (
    <div className={styles.wrap} aria-label="Event and shell log">
      <div className={styles.filters}>
        {FILTERS.map((f) => (
          <button
            key={f.id}
            type="button"
            className={`${styles.filter} ${filter === f.id ? styles.filterActive : ""}`}
            onClick={() => setFilter(f.id)}
          >
            {f.label}
          </button>
        ))}
      </div>

      <div className={styles.pane}>
        {filtered.map((ev) => (
          <LogEntryRow
            key={ev.seq}
            ev={ev}
            open={expandedSeq === ev.seq}
            onToggle={() => setExpandedSeq((prev) => (prev === ev.seq ? null : ev.seq))}
          />
        ))}
      </div>
    </div>
  );
}
