import type { FormEvent } from "react";
import { useState } from "react";
import type { JudgeChoice, SolveRequestPayload, UiConfig } from "../../api/types";
import styles from "../runs/NewRunModal.module.scss";

interface NewSolveModalProps {
  open: boolean;
  config: UiConfig | null;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (payload: SolveRequestPayload) => void;
}

const JUDGES: Array<"" | JudgeChoice> = ["", "jev", "model", "none"];

export function NewSolveModal({ open, config, submitting, onClose, onSubmit }: NewSolveModalProps) {
  const [text, setText] = useState("");
  const [workdir, setWorkdir] = useState("");
  const [plannerModel, setPlannerModel] = useState("");
  const [judge, setJudge] = useState<"" | JudgeChoice>("");

  if (!open) {
    return null;
  }

  function handleSubmit(e: FormEvent): void {
    e.preventDefault();
    onSubmit({
      text,
      workdir,
      planner_model: plannerModel || undefined,
      judge: judge || undefined,
    });
  }

  return (
    <div className={styles.backdrop} role="dialog" aria-modal="true" aria-label="New solve">
      <form className={styles.dialog} onSubmit={handleSubmit}>
        <h2 className={styles.title}>Start Solve Request</h2>
        <p className={styles.note}>
          Plans into verifiable nodes, routes across rungs, runs command checks and the judge.
        </p>

        <label className={styles.field}>
          <span>Request</span>
          <textarea
            className={styles.textarea}
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="Describe the goal to plan and verify"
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
            <span>Planner model</span>
            <select
              className={styles.select}
              value={plannerModel}
              onChange={(e) => setPlannerModel(e.target.value)}
            >
              <option value="">Default (opus)</option>
              {(config?.models ?? []).map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
          </label>

          <label className={styles.field}>
            <span>Judge</span>
            <select
              className={styles.select}
              value={judge}
              onChange={(e) => setJudge(e.target.value as "" | JudgeChoice)}
            >
              {JUDGES.map((j) => (
                <option key={j || "auto"} value={j}>
                  {j || "Auto (jev if key set)"}
                </option>
              ))}
            </select>
          </label>
        </div>

        <div className={styles.actions}>
          <button type="button" className={styles.btn} onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button type="submit" className={styles.primary} disabled={submitting}>
            {submitting ? "Starting…" : "Start Solve"}
          </button>
        </div>
      </form>
    </div>
  );
}
