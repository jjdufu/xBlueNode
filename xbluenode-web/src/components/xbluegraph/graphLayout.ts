import Graph from "graphology";
import forceAtlas2 from "graphology-layout-forceatlas2";
import type { BlueNode } from "../../lib/api/xblue.ts";

export type GraphLayoutMode = "CLUSTER" | "HIERARCHY" | "EGO";

export interface LayoutEdgeLike {
  id: string;
  link_type: string;
  src_node_id: string;
  dst_node_id: string;
  weight: number;
}

export interface LeafClusterInfo {
  readonly clusterId: string;
  readonly parentId: string;
  readonly typeName: string;
  readonly linkType: string;
  readonly direction: "OUT" | "IN";
  readonly members: readonly BlueNode[];
}

export interface FoldedGraphResult {
  readonly nodes: BlueNode[];
  readonly edges: LayoutEdgeLike[];
  readonly clustersById: ReadonlyMap<string, LeafClusterInfo>;
  readonly foldedLeafCount: number;
}

export interface ConnectedComponentSummary {
  readonly id: string;
  readonly hubId: string;
  readonly hubTitle: string;
  readonly hubType: string;
  readonly nodeIds: readonly string[];
  readonly size: number;
}

export const LEAF_CLUSTER_ID_PREFIX = "__leaf_cluster__:";
export const DEFAULT_LEAF_FOLD_THRESHOLD = 8;

export function isLeafClusterNodeId(id: string): boolean {
  return id.startsWith(LEAF_CLUSTER_ID_PREFIX);
}

/**
 * 16 visually distinct categorical colors for light/dark themes so on-screen node types
 * do not collide into identical orange/amber slots.
 */
export const DISTINCT_LIGHT_PALETTE = [
  "#2563eb", // 0: Blue
  "#059669", // 1: Emerald
  "#d97706", // 2: Amber
  "#7c3aed", // 3: Violet
  "#e11d48", // 4: Rose
  "#0891b2", // 5: Cyan
  "#ea580c", // 6: Orange
  "#0d9488", // 7: Teal
  "#c026d3", // 8: Fuchsia
  "#4f46e5", // 9: Indigo
  "#65a30d", // 10: Lime
  "#0284c7", // 11: Sky
  "#db2777", // 12: Pink
  "#475569", // 13: Slate
  "#b45309", // 14: Bronze
  "#dc2626", // 15: Red
] as const;

export const DISTINCT_DARK_PALETTE = [
  "#60a5fa", // 0: Soft Cobalt Sky
  "#38bdf8", // 1: Glacier Sky (CVD-safe replacement for Emerald)
  "#facc15", // 2: Okabe Gold
  "#a78bfa", // 3: Lavender Violet
  "#ff8e5e", // 4: Okabe Vermilion-Coral
  "#67e8f9", // 5: Ice Cyan
  "#fb923c", // 6: Tangerine Orange
  "#22d3ee", // 7: Bright Cyan
  "#e879f9", // 8: Orchid Fuchsia
  "#818cf8", // 9: Periwinkle Indigo
  "#fde047", // 10: Lemon Yellow (CVD-safe replacement for Lime)
  "#7dd3fc", // 11: Pale Sky
  "#f472b6", // 12: Magenta Pink
  "#cbd5e1", // 13: Silver Slate
  "#fdba74", // 14: Warm Peach
  "#fca5a5", // 15: Soft Coral Rose
] as const;

const PREFERRED_TYPE_SLOT: Readonly<Record<string, number>> = {
  factory: 0,
  plant: 0,
  warehouse: 1,
  storagehub: 1,
  hub: 1,
  order: 2,
  salesorder: 2,
  supplier: 3,
  vendor: 3,
  line: 3,
  productionline: 3,
  store: 4,
  customer: 4,
  workorder: 4,
  machine: 5,
  equipment: 5,
  doc: 5,
  sensor: 6,
  entity: 6,
  shipment: 7,
  product: 8,
  para: 9,
};

/**
 * Assigns non-colliding palette colors to every distinct node type currently visible
 * on the canvas (up to 16 completely distinct colors before wrapping).
 */
export function buildTypeColorMap(
  distinctTypes: readonly string[],
  isDark: boolean
): Map<string, string> {
  const palette = isDark ? DISTINCT_DARK_PALETTE : DISTINCT_LIGHT_PALETTE;
  const sorted = Array.from(new Set(distinctTypes.filter(Boolean))).sort();
  const usedSlots = new Set<number>();
  const colorByType = new Map<string, string>();

  // Pass 1: honor semantic preferred slot if not already taken
  const unassigned: string[] = [];
  for (const t of sorted) {
    const key = t.trim().toLowerCase().replace(/[^a-z0-9]/g, "");
    const pref = PREFERRED_TYPE_SLOT[key];
    if (pref !== undefined && !usedSlots.has(pref % palette.length)) {
      const slot = pref % palette.length;
      usedSlots.add(slot);
      colorByType.set(t, palette[slot] ?? palette[0]);
    } else {
      unassigned.push(t);
    }
  }

  // Pass 2: assign the next free distinct slot sequentially
  let nextSlot = 0;
  for (const t of unassigned) {
    let chosen: number | null = null;
    for (let offset = 0; offset < palette.length; offset += 1) {
      const candidate = (nextSlot + offset) % palette.length;
      if (!usedSlots.has(candidate)) {
        chosen = candidate;
        break;
      }
    }
    const slot = chosen ?? nextSlot % palette.length;
    usedSlots.add(slot);
    nextSlot = (slot + 1) % palette.length;
    colorByType.set(t, palette[slot] ?? palette[0]);
  }

  return colorByType;
}

/**
 * Collapses high-fanout homogeneous degree-1 leaf nodes (e.g., 85 Order nodes attached
 * to a single Warehouse) into synthetic count super-nodes (`订单 ×85`), eliminating radial
 * starburst clutter while preserving protected/selected/path nodes.
 */
export function foldHighFanoutLeaves(
  nodes: readonly BlueNode[],
  edges: readonly LayoutEdgeLike[],
  options: {
    enabled: boolean;
    threshold?: number;
    expandedClusterIds?: ReadonlySet<string>;
    protectedNodeIds?: ReadonlySet<string>;
    translateType?: (typeName: string) => string;
  }
): FoldedGraphResult {
  const threshold = Math.max(2, options.threshold ?? DEFAULT_LEAF_FOLD_THRESHOLD);
  if (!options.enabled || nodes.length < threshold + 1) {
    return {
      nodes: [...nodes],
      edges: [...edges],
      clustersById: new Map(),
      foldedLeafCount: 0,
    };
  }

  const nodeById = new Map<string, BlueNode>();
  for (const n of nodes) {
    nodeById.set(n.id, n);
  }

  // Build undirected neighbor map + incident edges per node
  const neighborsByNode = new Map<string, Set<string>>();
  const incidentByNode = new Map<string, LayoutEdgeLike[]>();
  for (const n of nodes) {
    neighborsByNode.set(n.id, new Set());
    incidentByNode.set(n.id, []);
  }
  for (const e of edges) {
    if (!nodeById.has(e.src_node_id) || !nodeById.has(e.dst_node_id)) continue;
    if (e.src_node_id === e.dst_node_id) continue;
    neighborsByNode.get(e.src_node_id)?.add(e.dst_node_id);
    neighborsByNode.get(e.dst_node_id)?.add(e.src_node_id);
    incidentByNode.get(e.src_node_id)?.push(e);
    incidentByNode.get(e.dst_node_id)?.push(e);
  }

  // Group eligible degree-1 leaf nodes by (parentId, leafType, linkType, direction)
  interface LeafGroupBucket {
    clusterId: string;
    parentId: string;
    typeName: string;
    linkType: string;
    direction: "OUT" | "IN";
    members: BlueNode[];
  }
  const buckets = new Map<string, LeafGroupBucket>();
  const protectedIds = options.protectedNodeIds;

  for (const n of nodes) {
    if (protectedIds?.has(n.id)) continue;
    const nbs = neighborsByNode.get(n.id);
    if (!nbs || nbs.size !== 1) continue;
    const parentId = Array.from(nbs)[0];
    if (!parentId) continue;
    // Do not fold a 2-node pair into itself if parent also only has degree 1
    const parentNbs = neighborsByNode.get(parentId);
    if (!parentNbs || parentNbs.size <= 1) continue;

    const inc = incidentByNode.get(n.id) ?? [];
    const primaryEdge = inc[0];
    if (!primaryEdge) continue;
    const direction: "OUT" | "IN" =
      primaryEdge.src_node_id === parentId ? "OUT" : "IN";
    const linkType = primaryEdge.link_type || "RELATES";
    const typeName = n.type_name || "Node";
    const clusterId = `${LEAF_CLUSTER_ID_PREFIX}${parentId}:${typeName}:${linkType}:${direction}`;

    const existing = buckets.get(clusterId);
    if (existing) {
      existing.members.push(n);
    } else {
      buckets.set(clusterId, {
        clusterId,
        parentId,
        typeName,
        linkType,
        direction,
        members: [n],
      });
    }
  }

  const foldedNodeIds = new Set<string>();
  const clustersById = new Map<string, LeafClusterInfo>();
  const syntheticNodes: BlueNode[] = [];
  const syntheticEdges: LayoutEdgeLike[] = [];

  for (const bucket of buckets.values()) {
    if (bucket.members.length < threshold) continue;
    if (options.expandedClusterIds?.has(bucket.clusterId)) continue;

    for (const m of bucket.members) {
      foldedNodeIds.add(m.id);
    }

    const typeLabel = options.translateType
      ? options.translateType(bucket.typeName)
      : bucket.typeName;

    clustersById.set(bucket.clusterId, {
      clusterId: bucket.clusterId,
      parentId: bucket.parentId,
      typeName: bucket.typeName,
      linkType: bucket.linkType,
      direction: bucket.direction,
      members: bucket.members,
    });

    syntheticNodes.push({
      id: bucket.clusterId,
      type_name: bucket.typeName,
      node_key: "",
      title: `${typeLabel} ×${bucket.members.length}`,
      properties: {
        __is_leaf_cluster: true,
        __cluster_count: bucket.members.length,
        __parent_id: bucket.parentId,
      },
      metrics: {
        count: bucket.members.length,
      },
    });

    syntheticEdges.push({
      id: `edge:${bucket.clusterId}`,
      link_type: bucket.linkType,
      src_node_id:
        bucket.direction === "OUT" ? bucket.parentId : bucket.clusterId,
      dst_node_id:
        bucket.direction === "OUT" ? bucket.clusterId : bucket.parentId,
      weight: bucket.members.length,
    });
  }

  if (foldedNodeIds.size === 0) {
    return {
      nodes: [...nodes],
      edges: [...edges],
      clustersById: new Map(),
      foldedLeafCount: 0,
    };
  }

  const keptNodes = nodes.filter((n) => !foldedNodeIds.has(n.id));
  const keptEdges = edges.filter(
    (e) => !foldedNodeIds.has(e.src_node_id) && !foldedNodeIds.has(e.dst_node_id)
  );

  return {
    nodes: [...keptNodes, ...syntheticNodes],
    edges: [...keptEdges, ...syntheticEdges],
    clustersById,
    foldedLeafCount: foldedNodeIds.size,
  };
}

/**
 * Extracts undirected connected components sorted by descending size,
 * annotating each component with its highest-degree hub node.
 */
export function extractConnectedComponents(
  nodes: readonly BlueNode[],
  edges: readonly LayoutEdgeLike[]
): ConnectedComponentSummary[] {
  const nodeById = new Map<string, BlueNode>();
  const adj = new Map<string, Set<string>>();
  for (const n of nodes) {
    nodeById.set(n.id, n);
    adj.set(n.id, new Set());
  }
  for (const e of edges) {
    if (!nodeById.has(e.src_node_id) || !nodeById.has(e.dst_node_id)) continue;
    if (e.src_node_id === e.dst_node_id) continue;
    adj.get(e.src_node_id)?.add(e.dst_node_id);
    adj.get(e.dst_node_id)?.add(e.src_node_id);
  }

  const visited = new Set<string>();
  const components: ConnectedComponentSummary[] = [];

  for (const n of nodes) {
    if (visited.has(n.id)) continue;
    const queue = [n.id];
    const compIds: string[] = [];
    visited.add(n.id);
    while (queue.length > 0) {
      const cur = queue.shift();
      if (!cur) break;
      compIds.push(cur);
      for (const nb of adj.get(cur) ?? []) {
        if (!visited.has(nb)) {
          visited.add(nb);
          queue.push(nb);
        }
      }
    }

    let hubId = compIds[0] ?? n.id;
    let maxDeg = -1;
    for (const cid of compIds) {
      const deg = adj.get(cid)?.size ?? 0;
      const isCluster = isLeafClusterNodeId(cid);
      const effectiveDeg = isCluster ? -0.5 : deg;
      if (effectiveDeg > maxDeg) {
        maxDeg = effectiveDeg;
        hubId = cid;
      }
    }
    const hub = nodeById.get(hubId);
    components.push({
      id: `comp:${hubId}`,
      hubId,
      hubTitle: hub?.title || hub?.node_key || hubId.slice(0, 8),
      hubType: hub?.type_name || "Node",
      nodeIds: compIds,
      size: compIds.length,
    });
  }

  return components.sort(
    (a, b) => b.size - a.size || a.hubTitle.localeCompare(b.hubTitle)
  );
}

/**
 * Filters a graph to the k-hop undirected ego neighborhood around `anchorId`
 * (or the highest-degree hub node if `anchorId` is absent).
 */
export function filterEgoNeighborhood(
  nodes: readonly BlueNode[],
  edges: readonly LayoutEdgeLike[],
  anchorId: string | null,
  maxHops = 2
): {
  anchorId: string | null;
  nodes: BlueNode[];
  edges: LayoutEdgeLike[];
  hopByNodeId: Map<string, number>;
} {
  if (nodes.length === 0) {
    return { anchorId: null, nodes: [], edges: [], hopByNodeId: new Map() };
  }

  const nodeById = new Map<string, BlueNode>();
  const adj = new Map<string, Set<string>>();
  for (const n of nodes) {
    nodeById.set(n.id, n);
    adj.set(n.id, new Set());
  }
  for (const e of edges) {
    if (!nodeById.has(e.src_node_id) || !nodeById.has(e.dst_node_id)) continue;
    adj.get(e.src_node_id)?.add(e.dst_node_id);
    adj.get(e.dst_node_id)?.add(e.src_node_id);
  }

  let resolvedAnchor =
    anchorId && nodeById.has(anchorId) ? anchorId : null;
  if (!resolvedAnchor) {
    let bestId = nodes[0]?.id ?? null;
    let bestDeg = -1;
    for (const n of nodes) {
      const deg = adj.get(n.id)?.size ?? 0;
      if (deg > bestDeg) {
        bestDeg = deg;
        bestId = n.id;
      }
    }
    resolvedAnchor = bestId;
  }

  if (!resolvedAnchor) {
    return { anchorId: null, nodes: [], edges: [], hopByNodeId: new Map() };
  }

  const hopByNodeId = new Map<string, number>([[resolvedAnchor, 0]]);
  const queue: string[] = [resolvedAnchor];
  while (queue.length > 0) {
    const cur = queue.shift();
    if (!cur) break;
    const hop = hopByNodeId.get(cur) ?? 0;
    if (hop >= maxHops) continue;
    for (const nb of adj.get(cur) ?? []) {
      if (!hopByNodeId.has(nb)) {
        hopByNodeId.set(nb, hop + 1);
        queue.push(nb);
      }
    }
  }

  const egoNodes = nodes.filter((n) => hopByNodeId.has(n.id));
  const egoEdges = edges.filter(
    (e) => hopByNodeId.has(e.src_node_id) && hopByNodeId.has(e.dst_node_id)
  );
  return {
    anchorId: resolvedAnchor,
    nodes: egoNodes,
    edges: egoEdges,
    hopByNodeId,
  };
}

function layoutSmallComponentRadial(
  compIds: readonly string[],
  adj: ReadonlyMap<string, Set<string>>,
  hubId: string
): Map<string, { x: number; y: number }> {
  const pos = new Map<string, { x: number; y: number }>();
  const n = compIds.length;
  if (n === 0) return pos;
  if (n === 1) {
    const id0 = compIds[0];
    if (id0) pos.set(id0, { x: 0, y: 0 });
    return pos;
  }
  if (n === 2) {
    const id0 = compIds[0];
    const id1 = compIds[1];
    if (id0) pos.set(id0, { x: -195, y: -36 });
    if (id1) pos.set(id1, { x: 195, y: 36 });
    return pos;
  }

  // BFS order from hub so connected nodes sit adjacent on the ring
  const ordered: string[] = [];
  const seen = new Set<string>([hubId]);
  const q = [hubId];
  while (q.length > 0) {
    const cur = q.shift();
    if (!cur) break;
    ordered.push(cur);
    for (const nb of adj.get(cur) ?? []) {
      if (!seen.has(nb)) {
        seen.add(nb);
        q.push(nb);
      }
    }
  }
  for (const id of compIds) {
    if (!seen.has(id)) ordered.push(id);
  }

  const hubDeg = adj.get(hubId)?.size ?? 0;
  const isStarLike = hubDeg >= Math.ceil((n - 1) * 0.55);

  if (isStarLike) {
    pos.set(hubId, { x: 0, y: 0 });
    const outer = ordered.filter((id) => id !== hubId);
    const radius = Math.max(175, outer.length * 40);
    outer.forEach((id, idx) => {
      const angle = (idx / outer.length) * Math.PI * 2 - Math.PI / 2;
      pos.set(id, {
        x: Math.cos(angle) * radius * 1.7,
        y: Math.sin(angle) * radius * 1.12,
      });
    });
  } else {
    const radius = Math.max(165, n * 42);
    ordered.forEach((id, idx) => {
      const angle = (idx / ordered.length) * Math.PI * 2 - Math.PI / 2;
      pos.set(id, {
        x: Math.cos(angle) * radius * 1.65,
        y: Math.sin(angle) * radius * 1.1,
      });
    });
  }

  return pos;
}

function layoutLargeComponentFa2(
  compIds: readonly string[],
  edges: readonly LayoutEdgeLike[]
): Map<string, { x: number; y: number }> {
  const sub = new Graph({ multi: false, type: "undirected" });
  const idSet = new Set(compIds);
  const goldenAngle = 2.399963229728653;

  compIds.forEach((id, idx) => {
    const r = Math.sqrt(idx + 0.6) * 42;
    const theta = idx * goldenAngle;
    sub.addNode(id, {
      x: Math.cos(theta) * r,
      y: Math.sin(theta) * r,
      size: 8,
    });
  });

  for (const e of edges) {
    if (
      idSet.has(e.src_node_id) &&
      idSet.has(e.dst_node_id) &&
      e.src_node_id !== e.dst_node_id &&
      !sub.hasEdge(e.src_node_id, e.dst_node_id)
    ) {
      sub.addEdge(e.src_node_id, e.dst_node_id);
    }
  }

  const inferred = forceAtlas2.inferSettings(sub);
  forceAtlas2.assign(sub, {
    iterations: 120,
    settings: {
      ...inferred,
      gravity: 0.3,
      scalingRatio: 60,
      adjustSizes: true,
      barnesHutOptimize: true,
      strongGravityMode: false,
      slowDown: 2,
    },
  });

  // Normalize minimum spatial span so dense clusters never collapse
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  sub.forEachNode((_id, attrs) => {
    const x = Number(attrs.x ?? 0);
    const y = Number(attrs.y ?? 0);
    minX = Math.min(minX, x);
    maxX = Math.max(maxX, x);
    minY = Math.min(minY, y);
    maxY = Math.max(maxY, y);
  });

  const targetMinSpan = Math.max(260, Math.sqrt(compIds.length) * 115);
  const curSpan = Math.max(maxX - minX, maxY - minY, 1);
  const scale = curSpan < targetMinSpan ? targetMinSpan / curSpan : 1;

  const pos = new Map<string, { x: number; y: number }>();
  sub.forEachNode((id, attrs) => {
    pos.set(id, {
      x: Number(attrs.x ?? 0) * scale,
      y: Number(attrs.y ?? 0) * scale,
    });
  });
  return pos;
}

function layoutComponentHierarchy(
  compIds: readonly string[],
  nodeById: ReadonlyMap<string, BlueNode>,
  edges: readonly LayoutEdgeLike[]
): Map<string, { x: number; y: number }> {
  const idSet = new Set(compIds);
  const outAdj = new Map<string, string[]>();
  const inDeg = new Map<string, number>();
  for (const id of compIds) {
    outAdj.set(id, []);
    inDeg.set(id, 0);
  }
  for (const e of edges) {
    if (
      idSet.has(e.src_node_id) &&
      idSet.has(e.dst_node_id) &&
      e.src_node_id !== e.dst_node_id
    ) {
      outAdj.get(e.src_node_id)?.push(e.dst_node_id);
      inDeg.set(e.dst_node_id, (inDeg.get(e.dst_node_id) ?? 0) + 1);
    }
  }

  // Assign topological layer depths with cycle protection
  const depth = new Map<string, number>();
  const roots = compIds.filter((id) => (inDeg.get(id) ?? 0) === 0);
  const seeds =
    roots.length > 0
      ? roots
      : [
          [...compIds].sort(
            (a, b) => (outAdj.get(b)?.length ?? 0) - (outAdj.get(a)?.length ?? 0)
          )[0] ?? compIds[0]!,
        ];

  const queue: string[] = [];
  for (const r of seeds) {
    depth.set(r, 0);
    queue.push(r);
  }

  const maxDepthCap = Math.min(compIds.length, 16);
  let visits = 0;
  const maxVisits = compIds.length * 12;
  while (queue.length > 0 && visits < maxVisits) {
    visits += 1;
    const cur = queue.shift();
    if (!cur) break;
    const curD = depth.get(cur) ?? 0;
    if (curD >= maxDepthCap) continue;
    for (const next of outAdj.get(cur) ?? []) {
      const prevD = depth.get(next);
      if (prevD === undefined || (prevD < curD + 1 && curD + 1 <= maxDepthCap)) {
        depth.set(next, curD + 1);
        queue.push(next);
      }
    }
  }
  for (const id of compIds) {
    if (!depth.has(id)) depth.set(id, 0);
  }

  const layers = new Map<number, string[]>();
  for (const id of compIds) {
    const d = depth.get(id) ?? 0;
    const list = layers.get(d);
    if (list) list.push(id);
    else layers.set(d, [id]);
  }

  const layerGapX = 480;
  const nodeGapY = 110;
  const pos = new Map<string, { x: number; y: number }>();

  const sortedDepths = Array.from(layers.keys()).sort((a, b) => a - b);
  sortedDepths.forEach((d, colIdx) => {
    const members = (layers.get(d) ?? []).sort((a, b) => {
      const na = nodeById.get(a);
      const nb = nodeById.get(b);
      const tCmp = (na?.type_name ?? "").localeCompare(nb?.type_name ?? "");
      if (tCmp !== 0) return tCmp;
      return (na?.title ?? a).localeCompare(nb?.title ?? b);
    });
    const totalH = (members.length - 1) * nodeGapY;
    members.forEach((id, rowIdx) => {
      pos.set(id, {
        x: colIdx * layerGapX,
        y: rowIdx * nodeGapY - totalH / 2,
      });
    });
  });

  return pos;
}

export interface LabelCandidate {
  readonly id: string;
  readonly text: string;
  readonly x: number;
  readonly y: number;
  readonly radius: number;
  readonly textWidth: number;
  readonly priority: number;
  readonly isPinned?: boolean;
  readonly isSelected?: boolean;
  readonly isCluster?: boolean;
}

export interface PlacedLabelBox {
  readonly id: string;
  readonly text: string;
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
  readonly centerX: number;
  readonly centerY: number;
  readonly placement: "bottom" | "top" | "right" | "left";
  readonly isPinned: boolean;
  readonly isSelected: boolean;
  readonly isCluster: boolean;
}

interface RectBox {
  readonly x1: number;
  readonly y1: number;
  readonly x2: number;
  readonly y2: number;
}

function rectsIntersect(a: RectBox, b: RectBox): boolean {
  return !(a.x2 <= b.x1 || a.x1 >= b.x2 || a.y2 <= b.y1 || a.y1 >= b.y2);
}

/**
 * Pixel-level Axis-Aligned Bounding Box (AABB) zero-overlap label placement solver.
 * Registers all visible node circles as hard obstacles so no label can paint over a node dot,
 * then places labels by priority trying bottom -> top -> right -> left and culling collisions.
 */
export function placeLabelsWithoutOverlap(
  candidates: readonly LabelCandidate[],
  viewportW: number,
  viewportH: number
): PlacedLabelBox[] {
  if (candidates.length === 0 || viewportW <= 0 || viewportH <= 0) {
    return [];
  }

  const circleObstacles: { readonly id: string; readonly box: RectBox }[] =
    candidates.map((c) => {
      const pad = c.radius + 3.5;
      return {
        id: c.id,
        box: {
          x1: c.x - pad,
          y1: c.y - pad,
          x2: c.x + pad,
          y2: c.y + pad,
        },
      };
    });

  const sorted = [...candidates].sort((a, b) => b.priority - a.priority);
  const placedBoxes: RectBox[] = [];
  const results: PlacedLabelBox[] = [];
  const pillH = 19;
  const padX = 12;
  const margin = 4;

  for (const c of sorted) {
    const pillW = Math.ceil(c.textWidth + padX);
    const gap = c.radius + 4;
    const rawOptions: {
      readonly placement: "bottom" | "top" | "right" | "left";
      readonly x: number;
      readonly y: number;
    }[] = [
      { placement: "bottom", x: c.x - pillW / 2, y: c.y + gap },
      { placement: "top", x: c.x - pillW / 2, y: c.y - gap - pillH },
      { placement: "right", x: c.x + gap + 2, y: c.y - pillH / 2 },
      { placement: "left", x: c.x - gap - 2 - pillW, y: c.y - pillH / 2 },
    ];

    let chosen: {
      readonly placement: "bottom" | "top" | "right" | "left";
      readonly x: number;
      readonly y: number;
      readonly box: RectBox;
    } | null = null;

    for (const opt of rawOptions) {
      const x = Math.max(margin, Math.min(viewportW - pillW - margin, opt.x));
      const y = Math.max(margin, Math.min(viewportH - pillH - margin, opt.y));
      const box: RectBox = {
        x1: x - 2,
        y1: y - 2,
        x2: x + pillW + 2,
        y2: y + pillH + 2,
      };

      // Reject if clamping pushed the label onto its own node circle
      const selfCircle: RectBox = {
        x1: c.x - c.radius - 1,
        y1: c.y - c.radius - 1,
        x2: c.x + c.radius + 1,
        y2: c.y + c.radius + 1,
      };
      if (rectsIntersect(box, selfCircle)) continue;

      const hitsNode = circleObstacles.some(
        (obs) => obs.id !== c.id && rectsIntersect(box, obs.box)
      );
      if (hitsNode && !c.isPinned) continue;

      const hitsLabel = placedBoxes.some((pb) => rectsIntersect(box, pb));
      if (hitsLabel && !c.isPinned) continue;

      if (!hitsNode && !hitsLabel) {
        chosen = { placement: opt.placement, x, y, box };
        break;
      }
      if (c.isPinned && !chosen) {
        chosen = { placement: opt.placement, x, y, box };
      }
    }

    if (!chosen && c.isPinned) {
      const fallback = rawOptions[0]!;
      const x = Math.max(margin, Math.min(viewportW - pillW - margin, fallback.x));
      const y = Math.max(margin, Math.min(viewportH - pillH - margin, fallback.y));
      chosen = {
        placement: "bottom",
        x,
        y,
        box: { x1: x - 2, y1: y - 2, x2: x + pillW + 2, y2: y + pillH + 2 },
      };
    }

    if (chosen) {
      if (!c.isPinned) {
        placedBoxes.push(chosen.box);
      }
      results.push({
        id: c.id,
        text: c.text,
        x: chosen.x,
        y: chosen.y,
        width: pillW,
        height: pillH,
        centerX: chosen.x + pillW / 2,
        centerY: chosen.y + pillH / 2,
        placement: chosen.placement,
        isPinned: Boolean(c.isPinned),
        isSelected: Boolean(c.isSelected),
        isCluster: Boolean(c.isCluster),
      });
    }
  }

  return results;
}

/**
 * Post-layout Axis-Aligned Bounding Box (AABB) collision resolution (Noverlap + LabelAdjust).
 * Treats every node as a physical rectangle encompassing its circle + centered below-node label
 * so nodes and their labels naturally separate before rendering.
 */
export function resolveBoundingBoxOverlaps(
  positions: Map<string, { x: number; y: number }>,
  nodes: readonly BlueNode[],
  options?: {
    halfWidth?: number;
    halfHeight?: number;
    maxIterations?: number;
  }
): Map<string, { x: number; y: number }> {
  if (nodes.length <= 1 || nodes.length > 260) {
    return positions;
  }
  const baseHalfW = options?.halfWidth ?? 84;
  const baseHalfH = options?.halfHeight ?? 38;
  const maxIter = options?.maxIterations ?? 28;

  const items = nodes
    .map((n) => {
      const p = positions.get(n.id);
      if (!p) return null;
      const isCluster = isLeafClusterNodeId(n.id);
      const labelLen = Math.min(12, Math.max(4, n.title.trim().length));
      const halfW = isCluster
        ? Math.max(baseHalfW, 64)
        : Math.max(54, Math.min(baseHalfW, labelLen * 6.8 + 16));
      const halfH = isCluster ? baseHalfH + 6 : baseHalfH;
      return { id: n.id, x: p.x, y: p.y, halfW, halfH };
    })
    .filter((v): v is NonNullable<typeof v> => v !== null);

  for (let iter = 0; iter < maxIter; iter += 1) {
    let movedAny = false;
    for (let i = 0; i < items.length; i += 1) {
      const a = items[i]!;
      for (let j = i + 1; j < items.length; j += 1) {
        const b = items[j]!;
        const dx = b.x - a.x;
        const dy = b.y - a.y;
        const reqX = a.halfW + b.halfW;
        const reqY = a.halfH + b.halfH;
        const overlapX = reqX - Math.abs(dx);
        const overlapY = reqY - Math.abs(dy);
        if (overlapX > 0 && overlapY > 0) {
          movedAny = true;
          // Push along minimum penetration axis with gentle damping
          if (overlapX < overlapY) {
            const sign = dx === 0 ? (i % 2 === 0 ? 1 : -1) : Math.sign(dx);
            const push = (overlapX * 0.54) * sign;
            a.x -= push;
            b.x += push;
          } else {
            const sign = dy === 0 ? (i % 2 === 0 ? 1 : -1) : Math.sign(dy);
            const push = (overlapY * 0.54) * sign;
            a.y -= push;
            b.y += push;
          }
        }
      }
    }
    if (!movedAny) break;
  }

  for (const it of items) {
    positions.set(it.id, { x: it.x, y: it.y });
  }
  return positions;
}

/**
 * Computes deterministic, collision-free 2D positions for all nodes across
 * `CLUSTER` (per-component independent radial/FA2), `HIERARCHY` (left-to-right DAG),
 * and `EGO` (concentric hop rings around anchor node).
 */
export function computeGraphLayout(
  nodes: readonly BlueNode[],
  edges: readonly LayoutEdgeLike[],
  mode: GraphLayoutMode,
  anchorNodeId: string | null = null
): Map<string, { x: number; y: number }> {
  const result = new Map<string, { x: number; y: number }>();
  if (nodes.length === 0) return result;
  if (nodes.length === 1) {
    const only = nodes[0];
    if (only) result.set(only.id, { x: 0, y: 0 });
    return result;
  }

  const nodeById = new Map<string, BlueNode>();
  const adj = new Map<string, Set<string>>();
  for (const n of nodes) {
    nodeById.set(n.id, n);
    adj.set(n.id, new Set());
  }
  for (const e of edges) {
    if (!nodeById.has(e.src_node_id) || !nodeById.has(e.dst_node_id)) continue;
    if (e.src_node_id === e.dst_node_id) continue;
    adj.get(e.src_node_id)?.add(e.dst_node_id);
    adj.get(e.dst_node_id)?.add(e.src_node_id);
  }

  if (mode === "EGO") {
    const ego = filterEgoNeighborhood(nodes, edges, anchorNodeId, 6);
    const byHop = new Map<number, string[]>();
    for (const n of nodes) {
      const h = ego.hopByNodeId.get(n.id) ?? 99;
      const arr = byHop.get(h);
      if (arr) arr.push(n.id);
      else byHop.set(h, [n.id]);
    }
    const hops = Array.from(byHop.keys()).sort((a, b) => a - b);
    let prevRadius = 0;
    for (const h of hops) {
      const ring = (byHop.get(h) ?? []).sort((a, b) =>
        (nodeById.get(a)?.type_name ?? "").localeCompare(
          nodeById.get(b)?.type_name ?? ""
        )
      );
      if (h === 0) {
        for (const id of ring) result.set(id, { x: 0, y: 0 });
        prevRadius = 0;
      } else {
        const radius = Math.max(
          prevRadius + 195,
          (ring.length * 56) / (Math.PI * 2)
        );
        // Stagger start angle per hop so 1-node and 2-node rings never align on a vertical line
        const baseAngle =
          ring.length === 1
            ? h % 2 === 1
              ? -Math.PI / 5
              : Math.PI + Math.PI / 5
            : ring.length === 2
              ? (h - 1) * 0.55 - Math.PI / 7
              : -Math.PI / 2 + (h - 1) * (Math.PI / ring.length);
        ring.forEach((id, idx) => {
          const angle = baseAngle + (idx / ring.length) * Math.PI * 2;
          result.set(id, {
            x: Math.cos(angle) * radius * 1.35,
            y: Math.sin(angle) * radius,
          });
        });
        prevRadius = radius;
      }
    }
    return resolveBoundingBoxOverlaps(result, nodes);
  }

  const components = extractConnectedComponents(nodes, edges);

  const compLayouts: {
    comp: ConnectedComponentSummary;
    pos: Map<string, { x: number; y: number }>;
    minX: number;
    minY: number;
    width: number;
    height: number;
  }[] = [];

  for (const comp of components) {
    let localPos: Map<string, { x: number; y: number }>;
    if (mode === "HIERARCHY") {
      localPos = layoutComponentHierarchy(comp.nodeIds, nodeById, edges);
    } else if (comp.size <= 14) {
      localPos = layoutSmallComponentRadial(comp.nodeIds, adj, comp.hubId);
    } else {
      localPos = layoutLargeComponentFa2(comp.nodeIds, edges);
    }

    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    for (const p of localPos.values()) {
      minX = Math.min(minX, p.x);
      maxX = Math.max(maxX, p.x);
      minY = Math.min(minY, p.y);
      maxY = Math.max(maxY, p.y);
    }
    compLayouts.push({
      comp,
      pos: localPos,
      minX: Number.isFinite(minX) ? minX : 0,
      minY: Number.isFinite(minY) ? minY : 0,
      width: Math.max(150, maxX - minX),
      height: Math.max(120, maxY - minY),
    });
  }

  if (mode === "HIERARCHY") {
    // Pack disconnected DAG components into 1 or 2 wide columns so labels never collide
    const hierCols = compLayouts.length >= 4 ? 2 : 1;
    const gapX = 460;
    const gapY = 200;
    let cursorX = 0;
    let cursorY = 0;
    let rowMaxH = 0;
    compLayouts.forEach((item, idx) => {
      for (const [id, p] of item.pos.entries()) {
        result.set(id, {
          x: p.x - item.minX + cursorX,
          y: p.y - item.minY + cursorY,
        });
      }
      rowMaxH = Math.max(rowMaxH, item.height);
      if ((idx + 1) % hierCols === 0) {
        cursorX = 0;
        cursorY += rowMaxH + gapY;
        rowMaxH = 0;
      } else {
        cursorX += item.width + gapX;
      }
    });
    return resolveBoundingBoxOverlaps(result, nodes, {
      halfWidth: 88,
      halfHeight: 36,
      maxIterations: 22,
    });
  }

  // CLUSTER mode: pack independent components into balanced rows with generous spacing
  const cols =
    compLayouts.length <= 2
      ? compLayouts.length
      : Math.max(2, Math.ceil(Math.sqrt(compLayouts.length)));
  const maxCompW = compLayouts.reduce((acc, item) => Math.max(acc, item.width), 0);
  const cellGapX = Math.max(380, Math.round(maxCompW * 0.24));
  const cellGapY = Math.max(240, Math.round(maxCompW * 0.16));
  let cursorX = 0;
  let cursorY = 0;
  let rowMaxH = 0;

  compLayouts.forEach((item, idx) => {
    for (const [id, p] of item.pos.entries()) {
      result.set(id, {
        x: p.x - item.minX + cursorX,
        y: p.y - item.minY + cursorY,
      });
    }
    rowMaxH = Math.max(rowMaxH, item.height);
    if ((idx + 1) % cols === 0) {
      cursorX = 0;
      cursorY += rowMaxH + cellGapY;
      rowMaxH = 0;
    } else {
      cursorX += item.width + cellGapX;
    }
  });

  return resolveBoundingBoxOverlaps(result, nodes);
}
