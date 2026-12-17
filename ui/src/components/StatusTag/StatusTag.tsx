import type { TagTone } from "../../domain/format";
import styles from "./StatusTag.module.scss";

interface StatusTagProps {
  tone: TagTone;
  label: string;
  pulse?: boolean;
}

export function StatusTag({ tone, label, pulse = false }: StatusTagProps) {
  return (
    <span className={`${styles.tag} ${styles[tone]}`}>
      {pulse && <span className={styles.dot} aria-hidden="true" />}
      {label}
    </span>
  );
}
