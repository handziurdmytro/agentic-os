import { useMemo, useState } from "react";
import type { RollbackPoint } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import type { LiveActivity } from "../../domain/activity";
import type { GraphNodeBox } from "../../domain/graphLayout";
import { layoutGraph } from "../../domain/graphLayout";
import { truncate } from "../../domain/format";
import type { TimelineNode } from "../../domain/sessionTree";
import styles from "./ExecutionGraph.module.scss";

interface ExecutionGraphProps {
  nodes: TimelineNode[];
  rollbackPoints: RollbackPoint[];
  selectedNodeId: string | null;
  activity?: LiveActivity | null;
  onSelect: (id: string) => void;
}

function GraphNodeItem({
  box,
  selected,
  pulsing,
  onSelect,
}: {
  box: GraphNodeBox;
  selected: boolean;
  pulsing: boolean;
  onSelect: (id: string) => void;
}) {
  return (
    <g
      className={styles.nodeGroup}
      transform={`translate(${box.x}, ${box.y})`}
      role="button"
      tabIndex={0}
      aria-label={`${box.node.title}: ${box.node.subtitle}`}
      onClick={() => onSelect(box.node.id)}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onSelect(box.node.id);
        }
      }}
    >
      <rect
        className={`${styles.box} ${selected ? styles.selectedBox : ""}`}
        width={box.w}
        height={box.h}
      />
      <circle
        cx={12}
        cy={15}
        r={4}
        className={`${styles[box.node.status]} ${pulsing ? styles.pulseDot : ""}`}
      />
      <text x={22} y={18} className={styles.title}>
        {truncate(box.node.title, 18)}
      </text>
      <text x={12} y={34} className={styles.sub}>
        {truncate(box.node.subtitle || `#${box.node.seqStart}`, 21)}
      </text>
      {box.canRollback && (
        <text x={box.w - 14} y={16} className={styles.checkpoint}>
          ◆
        </text>
      )}
    </g>
  );
}

function activityTagTone(kind: LiveActivity["kind"]): "info" | "warn" | "err" {
  if (kind === "awaiting_approval") {
    return "warn";
  }
  if (kind === "offline") {
    return "err";
  }
  return "info";
}

export function ExecutionGraph({
  nodes,
  rollbackPoints,
  selectedNodeId,
  activity = null,
  onSelect,
}: ExecutionGraphProps) {
  const [collapsed, setCollapsed] = useState(false);
  const layout = useMemo(() => layoutGraph(nodes, rollbackPoints), [nodes, rollbackPoints]);
  const live = Boolean(activity && activity.kind !== "offline");

  return (
    <section className={styles.panel} aria-label="Execution state graph">
      <div className={styles.header}>
        <div className={styles.heading}>
          <span>State Graph</span>
          <span>({nodes.length})</span>
          {activity && (
            <StatusTag
              tone={activityTagTone(activity.kind)}
              label={activity.label}
              pulse={live}
            />
          )}
        </div>
        <div className={styles.legend}>
          <span>◆ rollback checkpoint · click any node to inspect</span>
          <button type="button" className={styles.toggle} onClick={() => setCollapsed((p) => !p)}>
            {collapsed ? "Show graph" : "Hide graph"}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className={styles.canvasWrap}>
          {nodes.length === 0 ? (
            <div className={styles.empty}>No states yet.</div>
          ) : (
            <svg
              className={styles.svg}
              width={layout.width}
              height={layout.height}
              role="img"
              aria-label="Clickable session execution graph"
            >
              <defs>
                <marker id="aos-arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
                  <path d="M 0 1 L 9 5 L 0 9 z" fill="#b0b0b5" />
                </marker>
              </defs>
              {layout.edges.map((edge) => (
                <path
                  key={edge.id}
                  d={edge.d}
                  className={edge.kind === "trunk" ? styles.trunkEdge : styles.branchEdge}
                  markerEnd="url(#aos-arrow)"
                />
              ))}
              {layout.nodes.map((box) => {
                const isLiveTool =
                  live &&
                  (box.node.kind === "tool" || box.node.kind === "shell") &&
                  box.node.status === "running";
                return (
                  <GraphNodeItem
                    key={box.node.id}
                    box={box}
                    selected={box.node.id === selectedNodeId}
                    pulsing={isLiveTool}
                    onSelect={onSelect}
                  />
                );
              })}
            </svg>
          )}
        </div>
      )}
    </section>
  );
}
