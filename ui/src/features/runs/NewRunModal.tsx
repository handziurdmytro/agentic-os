import type { FormEvent } from "react";
import { useState } from "react";
import type { EffortLevel, RunRequestPayload, UiConfig } from "../../api/types";
import styles from "./NewRunModal.module.scss";

interface NewRunModalProps {
  open: boolean;
  config: UiConfig | null;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (payload: RunRequestPayload) => void;
}

const EFFORTS: Array<"" | EffortLevel> = ["", "low", "medium", "high", "xhigh", "max"];

export function NewRunModal({ open, config, submitting, onClose, onSubmit }: NewRunModalProps) {
  const [task, setTask] = useState("");
  const [workdir, setWorkdir] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState<"" | EffortLevel>("");
  const [maxTurns, setMaxTurns] = useState("30");

  if (!open) {
    return null;
  }

  function handleSubmit(e: FormEvent): void {
    e.preventDefault();
    const turns = Number(maxTurns);
    onSubmit({
      task,
      workdir,
      model: model || undefined,
      effort: effort || undefined,
      max_turns: Number.isFinite(turns) && turns > 0 ? turns : undefined,
    });
  }

  return (
    <div className={styles.backdrop} role="dialog" aria-modal="true" aria-label="New run">
      <form className={styles.dialog} onSubmit={handleSubmit}>
        <h2 className={styles.title}>Start Agent Run</h2>
        {config?.sandbox === "none" && (
          <p className={styles.note}>
            Unconfined sandbox: only shell calls that cannot be proven reversible ask for approval.
          </p>
        )}
        <label className={styles.field}>
          <span>Task</span>
          <textarea
            className={styles.textarea}
            value={task}
            onChange={(e) => setTask(e.target.value)}
            placeholder="Describe the task for the agent"
            required
          />
        </label>
        <label className={styles.field}>
          <span>Workdir (absolute path)</span>
          <input
            className={styles.input}
            value={workdir}
            onChange={(e) => setWorkdir(e.target.value)}
            placeholder="/path/to/repo"
            required
          />
        </label>
        <div className={styles.row}>
          <label className={styles.field}>
            <span>Model</span>
            <select className={styles.select} value={model} onChange={(e) => setModel(e.target.value)}>
              <option value="">Default ({config?.models[0] ?? "sonnet"})</option>
              {(config?.models ?? []).map((m) => (
                <option key={m} value={m}>{m}</option>
              ))}
            </select>
          </label>
          <label className={styles.field}>
            <span>Effort</span>
            <select
              className={styles.select}
              value={effort}
              onChange={(e) => setEffort(e.target.value as "" | EffortLevel)}
            >
              {EFFORTS.map((item) => (
                <option key={item || "default"} value={item}>{item || "Default"}</option>
              ))}
            </select>
          </label>
        </div>
        <label className={styles.field}>
          <span>Max turns</span>
          <input className={styles.input} type="number" min={1} value={maxTurns} onChange={(e) => setMaxTurns(e.target.value)} />
        </label>
        <div className={styles.actions}>
          <button type="button" className={styles.btn} onClick={onClose} disabled={submitting}>Cancel</button>
          <button type="submit" className={styles.primary} disabled={submitting}>
            {submitting ? "Starting…" : "Start Run"}
          </button>
        </div>
      </form>
    </div>
  );
}
