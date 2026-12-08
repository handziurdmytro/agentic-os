import type { TagTone } from "../../domain/format";
import styles from "./StatusTag.module.scss";

interface StatusTagProps {
  tone: TagTone;
  label: string;
}

export function StatusTag({ tone, label }: StatusTagProps) {
  return <span className={`${styles.tag} ${styles[tone]}`}>{label}</span>;
}
