import styles from "./ReplayBar.module.scss";

interface ReplayBarProps {
  total: number;
  cursor: number;
  playing: boolean;
  onSeek: (pos: number) => void;
  onTogglePlay: () => void;
}

export function ReplayBar({ total, cursor, playing, onSeek, onTogglePlay }: ReplayBarProps) {
  return (
    <footer className={styles.bar} aria-label="Replay controls">
      <button type="button" className={styles.btn} disabled={total === 0} onClick={onTogglePlay}>
        {playing ? "Pause" : "Replay"}
      </button>
      <input
        className={styles.slider}
        type="range"
        min={0}
        max={total}
        value={cursor}
        disabled={total === 0}
        onChange={(e) => onSeek(Number(e.target.value))}
        aria-label="Event cursor"
      />
      <span className={styles.pos}>
        {cursor} / {total}
      </span>
    </footer>
  );
}
