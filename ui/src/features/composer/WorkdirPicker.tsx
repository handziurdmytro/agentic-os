import type { ChangeEvent } from "react";
import { useRef } from "react";
import styles from "./WorkdirPicker.module.scss";

interface WorkdirPickerProps {
  value: string;
  recentDirs: string[];
  onChange: (path: string) => void;
}

interface DirectoryHandle {
  name: string;
}

type WindowWithPicker = Window & {
  showDirectoryPicker?: () => Promise<DirectoryHandle>;
};

function resolvePickedName(pickedName: string, current: string, recentDirs: string[]): string {
  const exact = recentDirs.find(
    (dir) => dir.endsWith(`/${pickedName}`) || dir.endsWith(`\\${pickedName}`),
  );
  if (exact) {
    return exact;
  }
  const reference = current.trim() || recentDirs[0] || "";
  const sep = reference.includes("\\") ? "\\" : "/";
  const idx = reference.lastIndexOf(sep);
  if (idx > 0) {
    return `${reference.slice(0, idx)}${sep}${pickedName}`;
  }
  return pickedName;
}

export function WorkdirPicker({ value, recentDirs, onChange }: WorkdirPickerProps) {
  const inputRef = useRef<HTMLInputElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  async function handleBrowse(): Promise<void> {
    const picker = (window as WindowWithPicker).showDirectoryPicker;
    if (picker) {
      try {
        const handle = await picker();
        onChange(resolvePickedName(handle.name, value, recentDirs));
        inputRef.current?.focus();
        return;
      } catch {
        return;
      }
    }
    fileRef.current?.click();
  }

  function handleFallback(e: ChangeEvent<HTMLInputElement>): void {
    const file = e.target.files?.[0];
    if (!file) {
      return;
    }
    const rel = file.webkitRelativePath || file.name;
    const folder = rel.split("/")[0] || file.name;
    onChange(resolvePickedName(folder, value, recentDirs));
    inputRef.current?.focus();
    e.target.value = "";
  }

  return (
    <div className={styles.wrap}>
      <input
        ref={inputRef}
        className={styles.input}
        list="aos-recent-workdirs"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder="/path/to/project"
        aria-label="Working directory"
      />
      <datalist id="aos-recent-workdirs">
        {recentDirs.map((dir) => (
          <option key={dir} value={dir} />
        ))}
      </datalist>
      <button type="button" className={styles.browse} onClick={() => void handleBrowse()}>
        Browse…
      </button>
      <input
        ref={fileRef}
        type="file"
        hidden
        {...({ webkitdirectory: "", directory: "" } as Record<string, string>)}
        onChange={handleFallback}
      />
    </div>
  );
}
