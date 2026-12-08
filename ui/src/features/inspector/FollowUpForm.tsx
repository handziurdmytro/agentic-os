import type { FormEvent } from "react";
import { useState } from "react";
import styles from "./FollowUpForm.module.scss";

interface FollowUpFormProps {
  enabled: boolean;
  sending: boolean;
  onSend: (text: string) => void;
}

export function FollowUpForm({ enabled, sending, onSend }: FollowUpFormProps) {
  const [text, setText] = useState("");

  if (!enabled) {
    return null;
  }

  function handleSubmit(e: FormEvent): void {
    e.preventDefault();
    const trimmed = text.trim();
    if (!trimmed) {
      return;
    }
    onSend(trimmed);
    setText("");
  }

  return (
    <form className={styles.form} onSubmit={handleSubmit}>
      <input
        className={styles.input}
        value={text}
        onChange={(e) => setText(e.target.value)}
        placeholder="Send a follow-up message to continue this session…"
        disabled={sending}
      />
      <button type="submit" className={styles.btn} disabled={sending || !text.trim()}>
        {sending ? "Sending…" : "Send"}
      </button>
    </form>
  );
}
