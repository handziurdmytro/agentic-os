import type { RollbackPoint } from "../api/types";
import type { TimelineNode } from "./sessionTree";

export interface GraphNodeBox {
  node: TimelineNode;
  x: number;
  y: number;
  w: number;
  h: number;
  canRollback: boolean;
}

export interface GraphEdge {
  id: string;
  d: string;
  kind: "trunk" | "branch";
}

export interface GraphLayout {
  nodes: GraphNodeBox[];
  edges: GraphEdge[];
  width: number;
  height: number;
}

const NODE_W = 152;
const NODE_H = 44;
const COL_STEP = 188;
const ROW_STEP = 64;
const PAD_X = 24;
const PAD_Y = 20;

export function layoutGraph(
  timeline: TimelineNode[],
  rollbackPoints: RollbackPoint[],
): GraphLayout {
  const rollbackSet = new Set(
    rollbackPoints.filter((p) => p.checkpoint !== null).map((p) => p.seq),
  );
  const placed: GraphNodeBox[] = [];
  const byId = new Map<string, GraphNodeBox>();
  const childCount = new Map<string, number>();

  let col = 0;
  let maxRow = 0;

  for (const node of timeline) {
    let x: number;
    let row: number;
    if (node.lane === 0) {
      x = PAD_X + col * COL_STEP;
      row = 0;
      col += 1;
    } else {
      const parent = node.parentId ? byId.get(node.parentId) : undefined;
      const idx = parent ? (childCount.get(parent.node.id) ?? 0) : 0;
      if (parent) {
        childCount.set(parent.node.id, idx + 1);
      }
      x = parent ? parent.x + 22 : PAD_X + Math.max(0, col - 1) * COL_STEP;
      row = idx + 1;
    }
    maxRow = Math.max(maxRow, row);
    const box: GraphNodeBox = {
      node,
      x,
      y: PAD_Y + row * ROW_STEP,
      w: NODE_W,
      h: NODE_H,
      canRollback: rollbackSet.has(node.seqEnd),
    };
    placed.push(box);
    byId.set(node.id, box);
  }

  const edges = buildEdges(placed, byId);
  const width = Math.max(480, PAD_X * 2 + Math.max(1, col) * COL_STEP);
  const height = Math.max(120, PAD_Y * 2 + (maxRow + 1) * ROW_STEP);
  return { nodes: placed, edges, width, height };
}

function buildEdges(placed: GraphNodeBox[], byId: Map<string, GraphNodeBox>): GraphEdge[] {
  const edges: GraphEdge[] = [];
  for (const box of placed) {
    const parent = box.node.parentId ? byId.get(box.node.parentId) : undefined;
    if (!parent) {
      continue;
    }
    if (box.node.lane === 0) {
      const x1 = parent.x + parent.w;
      const y1 = parent.y + parent.h / 2;
      const x2 = box.x;
      const y2 = box.y + box.h / 2;
      edges.push({ id: `${parent.node.id}->${box.node.id}`, d: `M${x1} ${y1} L${x2} ${y2}`, kind: "trunk" });
    } else {
      const x1 = parent.x + 14;
      const y1 = parent.y + parent.h;
      const x2 = box.x;
      const y2 = box.y + box.h / 2;
      edges.push({
        id: `${parent.node.id}->${box.node.id}`,
        d: `M${x1} ${y1} L${x1} ${y2 - 8} Q${x1} ${y2} ${x1 + 8} ${y2} L${x2} ${y2}`,
        kind: "branch",
      });
    }
  }
  return edges;
}
