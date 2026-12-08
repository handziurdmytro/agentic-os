import type { FormEvent } from "react";
import { useState } from "react";
import type { FileChange, RollbackPoint } from "../../api/types";
import modalStyles from "../runs/NewRunModal.module.scss";
import styles from "./RollbackModal.module.scss";

interface RollbackModalProps {
  point: RollbackPoint | null;
  changes: FileChange[];
  loading: boolean;
  submitting: boolean;
  onClose: () => void;
  onConfirm: (atSeq: number, text?: string) => void;
}

export function RollbackModal({
  point,
  changes,
  loading,
  submitting,
  onClose,
  onConfirm,
}: RollbackModalProps) {
  const [text, setText] = useState("");

  if (!point) {
    return null;
  }

  function handleSubmit(e: FormEvent): void {
    e.preventDefault();
    if (!point) {
      return;
    }
    const trimmed = text.trim();
    onConfirm(point.seq, point.needs_message && trimmed ? trimmed : undefined);
    setText("");
  }

  return (
    <div className={modalStyles.backdrop} role="dialog" aria-modal="true" aria-label="Rollback">
      <form className={modalStyles.dialog} onSubmit={handleSubmit}>
        <h2 className={modalStyles.title}>Rollback to #{point.seq}</h2>
        <p className={modalStyles.note}>
          Restores the workdir to checkpoint <code>{point.checkpoint?.slice(0, 8)}</code> and forks
          a new session. The parent session stays unchanged.
        </p>

        {loading ? (
          <p className={modalStyles.note}>Computing file diff…</p>
        ) : (
          <div className={styles.list}>
            {changes.length === 0 ? (
              <span>No file changes in workdir.</span>
            ) : (
              changes.map((c) => (
                <div key={c.path} className={styles.change}>
                  <span>
                    [{c.kind}] {c.path}
                  </span>
                  <span>
                    {c.added !== null && <span className={styles.added}>+{c.added} </span>}
                    {c.removed !== null && <span className={styles.removed}>-{c.removed}</span>}
                  </span>
                </div>
              ))
            )}
          </div>
        )}

        {point.needs_message && (
          <label className={modalStyles.field}>
            <span>Optional follow-up message (starts immediately)</span>
            <textarea
              className={modalStyles.textarea}
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder="Leave empty to fork without continuing"
            />
          </label>
        )}

        <div className={modalStyles.actions}>
          <button
            type="button"
            className={modalStyles.btn}
            onClick={onClose}
            disabled={submitting}
          >
            Cancel
          </button>
          <button
            type="submit"
            className={modalStyles.primary}
            disabled={loading || submitting}
          >
            {submitting ? "Rolling back…" : "Confirm Rollback"}
          </button>
        </div>
      </form>
    </div>
  );
}
