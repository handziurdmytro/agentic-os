import type { TimelineNode } from "../../domain/sessionTree";
import { formatMicroUsd } from "../../domain/format";
import styles from "./ExecutionTree.module.scss";

interface ExecutionTreeProps {
  nodes: TimelineNode[];
  selectedNodeId: string | null;
  onSelect: (id: string) => void;
}

export function ExecutionTree({ nodes, selectedNodeId, onSelect }: ExecutionTreeProps) {
  if (nodes.length === 0) {
    return <div className={styles.empty}>No events to display.</div>;
  }

  return (
    <div className={styles.tree} role="listbox" aria-label="Execution timeline">
      {nodes.map((node) => {
        const isSelected = node.id === selectedNodeId;
        const rowClass = [
          styles.row,
          node.depth > 0 ? styles.indent : "",
          isSelected ? styles.selected : "",
        ]
          .filter(Boolean)
          .join(" ");

        return (
          <button
            key={node.id}
            type="button"
            role="option"
            aria-selected={isSelected}
            className={rowClass}
            onClick={() => onSelect(node.id)}
          >
            <span className={`${styles.dot} ${styles[node.status]}`} />
            <span className={styles.main}>
              <span className={styles.title}>{node.title}</span>
              {node.subtitle && <span className={styles.sub}>{node.subtitle}</span>}
            </span>
            <span className={styles.right}>
              {node.costMicroUsd > 0 && <span>{formatMicroUsd(node.costMicroUsd)}</span>}
              <span>#{node.seqStart}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}
