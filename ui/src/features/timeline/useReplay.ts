import { useEffect, useState } from "react";

interface UseReplayResult {
  cursor: number;
  playing: boolean;
  seek: (pos: number) => void;
  togglePlay: () => void;
}

export function useReplay(total: number, resetKey: string | null): UseReplayResult {
  const [cursor, setCursor] = useState(total);
  const [playing, setPlaying] = useState(false);

  useEffect(() => {
    setPlaying(false);
  }, [resetKey]);

  useEffect(() => {
    if (!playing) {
      setCursor(total);
    }
  }, [total, playing, resetKey]);

  useEffect(() => {
    if (!playing) {
      return;
    }
    const id = window.setInterval(() => {
      setCursor((prev) => {
        if (prev >= total) {
          setPlaying(false);
          return total;
        }
        return prev + 1;
      });
    }, 350);
    return () => window.clearInterval(id);
  }, [playing, total]);

  function seek(pos: number): void {
    setPlaying(false);
    setCursor(Math.max(0, Math.min(total, pos)));
  }

  function togglePlay(): void {
    if (playing) {
      setPlaying(false);
      return;
    }
    setCursor((prev) => (prev >= total ? 0 : prev));
    setPlaying(true);
  }

  return { cursor, playing, seek, togglePlay };
}
