import type { GenreNode } from "./types";

/** Depth-first search of the genre tree for a node by its path-based id. */
export function findGenreNodeById(nodes: GenreNode[], id: string): GenreNode | null {
  for (const n of nodes) {
    if (n.id === id) return n;
    const hit = n.children ? findGenreNodeById(n.children, id) : null;
    if (hit) return hit;
  }
  return null;
}

/** One visible row of a flattened genre tree. */
export interface GenreTreeRow {
  node: GenreNode;
  depth: number;
  hasChildren: boolean;
  isLastChild: boolean;
  /** Per ancestor depth: whether that ancestor has later siblings, so its
      guide line continues past this row. */
  continuationMask: boolean[];
}

/** Flattens the tree into display rows, descending only into expanded ids. */
export function flattenGenreTree(
  nodes: GenreNode[],
  expanded: Set<string>,
  depth = 0,
  mask: boolean[] = [],
): GenreTreeRow[] {
  const rows: GenreTreeRow[] = [];
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i];
    const hasChildren = !!node.children?.length;
    const isLastChild = i === nodes.length - 1;
    rows.push({ node, depth, hasChildren, isLastChild, continuationMask: mask });
    if (hasChildren && expanded.has(node.id)) {
      rows.push(...flattenGenreTree(node.children!, expanded, depth + 1, [...mask, !isLastChild]));
    }
  }
  return rows;
}
