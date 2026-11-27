import { useEffect, useMemo, useRef, useState } from "react";
import Graph from "graphology";
import forceAtlas2 from "graphology-layout-forceatlas2";
import FA2Layout from "graphology-layout-forceatlas2/worker";
import { LocateFixed, Maximize2, Minimize2, ZoomIn, ZoomOut } from "lucide-react";
import Sigma, { DEFAULT_STYLES } from "sigma";
import { useI18n } from "@/i18n";
import { useTheme } from "@/lib/theme";
import { cn } from "@/lib/utils";
import type { AlgoTopEntry, BlueNode } from "@/lib/api/xblue";
import type { AlgoVisualMode } from "@/components/xbluegraph/AlgoPanel";
import {
  buildTypeColorMap,
  computeGraphLayout,
  DISTINCT_DARK_PALETTE,
  DISTINCT_LIGHT_PALETTE,
  isLeafClusterNodeId,
  placeLabelsWithoutOverlap,
  type GraphLayoutMode,
  type LabelCandidate,
} from "@/components/xbluegraph/graphLayout";

export type GraphColorMode = "TYPE" | "METRIC" | "ALGO";
export type { GraphLayoutMode };

export interface CanvasEdge {
  id: string;
  link_type: string;
  src_node_id: string;
  dst_node_id: string;
  weight: number;
}

export interface SigmaCanvasProps {
  nodes: BlueNode[];
  edges: CanvasEdge[];
  /** Full unfiltered type list so type colors stay identical across filters and Ego mode. */
  allDistinctTypes?: readonly string[];
  selectedNodeId: string | null;
  highlightedPathIds: string[];
  colorMode: GraphColorMode;
  colorMetricKey: string;
  algoMode: AlgoVisualMode;
  algoEntries: AlgoTopEntry[];
  fa2Running: boolean;
  layoutMode?: GraphLayoutMode;
  anchorNodeId?: string | null;
  layoutRevision?: number;
  isDark?: boolean;
  testId?: string;
  className?: string;
  onSelectNode: (nodeId: string) => void;
  onExpandNode?: (nodeId: string) => void;
  onSetPathEndpoint?: (role: "from" | "to", nodeId: string) => void;
}

export const LIGHT_TYPE_PALETTE = DISTINCT_LIGHT_PALETTE;
export const DARK_TYPE_PALETTE = DISTINCT_DARK_PALETTE;
export { buildTypeColorMap };

const SEMANTIC_TYPE_SLOT: Readonly<Record<string, number>> = {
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

const NODE_TYPE_ZH_MAP: Readonly<Record<string, string>> = {
  factory: "工厂",
  warehouse: "仓库",
  order: "订单",
  workorder: "生产工单",
  line: "生产产线",
  productionline: "生产产线",
  machine: "机台设备",
  sensor: "物联传感",
  supplier: "供应商",
  store: "门店客户",
  shipment: "物流运单",
  product: "物料产品",
  doc: "知识文档",
  entity: "知识实体",
  para: "正文段落",
  customsport: "通关口岸",
  regionalhub: "区域分拨仓",
  waferfab: "晶圆制造厂",
  lithotool: "关键光刻机",
  autooemorder: "车企保供订单",
  specialtyvendor: "特种材料商",
  waferlotevent: "晶圆批次事件",
  hospitalcampus: "医疗院区",
  clinicaldept: "急诊与重症科室",
  ambulanceunit: "急救转运车组",
  lifesupportunit: "生命支持设备",
  wardcapacitycube: "院区周转汇总块",
  corpgroup: "集团系主体",
  legalentity: "关联法人企业",
  creditfacility: "授信借据明细",
  beneficialowner: "实际控制人",
  industryexposure: "行业敞口汇总",
  substation: "变电站",
  feederline: "配电馈线",
  transformer: "主变压器",
  disttransformer: "台区配变",
  gridzonesummary: "供电分区汇总",
  powerplant: "发电厂",
  switchorder: "倒闸操作单",
  criticalload: "重点负荷用户",
  distributedgen: "分布式电源",
  region: "区域",
  sku: "商品SKU",
  promotion: "促销活动",
};

const EDGE_TYPE_ZH_MAP: Readonly<Record<string, string>> = {
  SUPPLIES: "供应",
  FULFILLS: "履约",
  ASSIGNED_TO: "派工",
  HAS_LINE: "下辖产线",
  HAS_MACHINE: "配备机台",
  HAS_SENSOR: "挂载传感",
  LOCATED_IN: "位于",
  MENTIONS: "提及",
  HAS_PARA: "包含段落",
  CO_OCCURS: "同段共现",
  RELATES: "关联",
  RELATED_TO: "关联",
};

export function translateNodeTypeLabel(
  typeName: string,
  isZh: boolean
): string {
  if (!typeName) return "-";
  if (!isZh) return typeName;
  const key = typeName.trim().toLowerCase().replace(/[^a-z0-9]/g, "");
  return NODE_TYPE_ZH_MAP[key] ?? typeName;
}

export function translateEdgeTypeLabel(relType: string, isZh: boolean): string {
  if (!relType) return "";
  if (!isZh) return relType;
  return EDGE_TYPE_ZH_MAP[relType.toUpperCase()] ?? relType;
}

export function resolveNodeTypeColor(
  typeName: string,
  fallbackIndex: number,
  isDark: boolean
): string {
  const palette = isDark ? DARK_TYPE_PALETTE : LIGHT_TYPE_PALETTE;
  const key = typeName.trim().toLowerCase().replace(/[^a-z0-9]/g, "");
  const semanticIdx = SEMANTIC_TYPE_SLOT[key];
  if (semanticIdx !== undefined) {
    return palette[semanticIdx % palette.length] ?? palette[0];
  }
  let hash = 0;
  for (let i = 0; i < key.length; i += 1) {
    hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
  }
  const slot =
    key.length > 0 ? hash % palette.length : fallbackIndex % palette.length;
  return palette[slot] ?? palette[0];
}

function isWebGl2Supported(): boolean {
  if (typeof document === "undefined") return false;
  try {
    const probe = document.createElement("canvas");
    return Boolean(probe.getContext("webgl2"));
  } catch {
    return false;
  }
}

interface NodeVisual {
  color: string;
  size: number;
  highlighted: boolean;
}

interface FallbackProjection {
  minX: number;
  spanX: number;
  minY: number;
  spanY: number;
  w: number;
  h: number;
  pad: number;
}

export function SigmaCanvas({
  nodes,
  edges,
  allDistinctTypes,
  selectedNodeId,
  highlightedPathIds,
  colorMode,
  colorMetricKey,
  algoMode,
  algoEntries,
  fa2Running,
  layoutMode = "CLUSTER",
  anchorNodeId = null,
  layoutRevision = 0,
  isDark: isDarkProp,
  testId = "xbluegraph-canvas",
  className,
  onSelectNode,
  onExpandNode,
  onSetPathEndpoint,
}: SigmaCanvasProps) {
  const { isZh, tx } = useI18n();
  const { isDark: themeDark } = useTheme();
  const isDark = isDarkProp ?? themeDark;

  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const labelOverlayCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const fallbackCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const graph = useMemo(() => new Graph({ multi: true, type: "directed" }), []);
  const sigmaRef = useRef<Sigma | null>(null);
  const fa2Ref = useRef<FA2Layout | null>(null);
  const hoveredNodeIdRef = useRef<string | null>(null);
  const selectedNodeIdRef = useRef<string | null>(selectedNodeId);
  const highlightedPathSetRef = useRef<Set<string>>(new Set(highlightedPathIds));
  const drawOverlayLabelsRef = useRef<(() => void) | null>(null);
  const positionsRef = useRef<Map<string, { x: number; y: number }>>(new Map());
  const prevFingerprintRef = useRef<string>("");
  const drawFallbackRef = useRef<(() => void) | null>(null);
  const projectionRef = useRef<FallbackProjection | null>(null);
  const fallbackZoomRef = useRef<number>(1);
  const fallbackDragRef = useRef<{
    nodeId: string;
    lockedProj: FallbackProjection;
    moved: boolean;
  } | null>(null);

  const [webglReady, setWebglReady] = useState<boolean>(() =>
    isWebGl2Supported()
  );
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [cursorMode, setCursorMode] = useState<
    "default" | "grab" | "grabbing"
  >("default");
  const [contextMenu, setContextMenu] = useState<{
    nodeId: string;
    title: string;
    x: number;
    y: number;
  } | null>(null);

  const selectRef = useRef(onSelectNode);
  const expandRef = useRef(onExpandNode);
  const isDarkRef = useRef(isDark);
  useEffect(() => {
    selectRef.current = onSelectNode;
    expandRef.current = onExpandNode;
    isDarkRef.current = isDark;
    selectedNodeIdRef.current = selectedNodeId;
    highlightedPathSetRef.current = new Set(highlightedPathIds);
    drawOverlayLabelsRef.current?.();
  }, [highlightedPathIds, isDark, onExpandNode, onSelectNode, selectedNodeId]);

  useEffect(() => {
    const onFsChange = () => {
      setIsFullscreen(Boolean(document.fullscreenElement));
    };
    document.addEventListener("fullscreenchange", onFsChange);
    return () => document.removeEventListener("fullscreenchange", onFsChange);
  }, []);

  const neighborIdSet = useMemo(() => {
    const set = new Set<string>();
    if (!selectedNodeId) return set;
    for (const e of edges) {
      if (e.src_node_id === selectedNodeId) set.add(e.dst_node_id);
      if (e.dst_node_id === selectedNodeId) set.add(e.src_node_id);
    }
    return set;
  }, [edges, selectedNodeId]);

  const visualByNodeId = useMemo(() => {
    const palette = isDark ? DARK_TYPE_PALETTE : LIGHT_TYPE_PALETTE;
    const accentBlue = isDark ? "#3b82f6" : "#2563eb";

    const distinctTypes =
      allDistinctTypes && allDistinctTypes.length > 0
        ? allDistinctTypes
        : Array.from(
            new Set(nodes.map((n) => n.type_name).filter(Boolean))
          ).sort();
    const typeColorMap = buildTypeColorMap(distinctTypes, isDark);

    const algoMap = new Map(algoEntries.map((e) => [e.node_id, e]));
    let maxScore = 0;
    for (const e of algoEntries) {
      if (e.score !== null && e.score > maxScore) maxScore = e.score;
    }

    let minMetric = Infinity;
    let maxMetric = -Infinity;
    if (colorMode === "METRIC" && colorMetricKey) {
      for (const n of nodes) {
        const val = n.metrics?.[colorMetricKey];
        if (typeof val === "number" && Number.isFinite(val)) {
          minMetric = Math.min(minMetric, val);
          maxMetric = Math.max(maxMetric, val);
        }
      }
    }

    const pathSet = new Set(highlightedPathIds);
    const map = new Map<string, NodeVisual>();

    for (const n of nodes) {
      const isSelected = n.id === selectedNodeId;
      const isInPath = pathSet.has(n.id);
      const isNeighbor = neighborIdSet.has(n.id);
      const isCluster = isLeafClusterNodeId(n.id);
      const clusterCount =
        isCluster && typeof n.metrics?.count === "number" ? n.metrics.count : 0;
      const algoEntry = algoMap.get(n.id);

      let baseSize = isCluster
        ? Math.min(15, Math.round(9 + Math.log2(Math.max(2, clusterCount))))
        : 7;
      let color =
        typeColorMap.get(n.type_name) ??
        resolveNodeTypeColor(n.type_name, 0, isDark);

      if (colorMode === "METRIC" && colorMetricKey) {
        const val = n.metrics?.[colorMetricKey];
        if (typeof val === "number" && Number.isFinite(val)) {
          const span = maxMetric - minMetric;
          const ratio = span > 0 ? (val - minMetric) / span : 0.5;
          baseSize = Math.round(6 + ratio * 9);
          color =
            ratio >= 0.7 ? accentBlue : ratio >= 0.35 ? "#06b6d4" : "#71717a";
        }
      }

      if (colorMode === "ALGO" || algoMode !== "NONE") {
        if (
          algoMode === "SCORE_SIZE" &&
          algoEntry?.score !== null &&
          algoEntry?.score !== undefined &&
          maxScore > 0
        ) {
          baseSize = Math.round(6 + (algoEntry.score / maxScore) * 11);
        }
        if (
          algoMode === "COMMUNITY_COLOR" &&
          algoEntry?.community !== null &&
          algoEntry?.community !== undefined
        ) {
          color =
            palette[Math.abs(algoEntry.community) % palette.length] ??
            accentBlue;
        }
      }

      const size = isSelected
        ? Math.max(baseSize + 4.5, 11.5)
        : isInPath
          ? Math.max(baseSize + 3, 10)
          : isNeighbor
            ? Math.max(baseSize + 1.5, 8)
            : baseSize;

      map.set(n.id, {
        color,
        size,
        highlighted: isSelected || isInPath,
      });
    }
    return map;
  }, [
    algoEntries,
    algoMode,
    allDistinctTypes,
    colorMetricKey,
    colorMode,
    highlightedPathIds,
    isDark,
    neighborIdSet,
    nodes,
    selectedNodeId,
  ]);

  // Sync nodes, edges, and ForceAtlas2 well-spaced layout into Graphology
  useEffect(() => {
    const incomingIds = new Set(nodes.map((n) => n.id));
    for (const oldId of graph.nodes()) {
      if (!incomingIds.has(oldId)) {
        graph.dropNode(oldId);
      }
    }

    const goldenAngle = 2.399963229728653;
    nodes.forEach((n, idx) => {
      const savedPos = positionsRef.current.get(n.id);
      const hasInGraph = graph.hasNode(n.id);
      const radius = nodes.length <= 1 ? 0 : Math.sqrt(idx + 0.6) * 34;
      const theta = idx * goldenAngle;
      const defaultX = Math.cos(theta) * radius;
      const defaultY = Math.sin(theta) * radius;

      const x = hasInGraph
        ? Number(graph.getNodeAttribute(n.id, "x") ?? savedPos?.x ?? defaultX)
        : (savedPos?.x ?? defaultX);
      const y = hasInGraph
        ? Number(graph.getNodeAttribute(n.id, "y") ?? savedPos?.y ?? defaultY)
        : (savedPos?.y ?? defaultY);

      const vis = visualByNodeId.get(n.id) ?? {
        color: resolveNodeTypeColor(n.type_name, idx, isDark),
        size: 6.5,
        highlighted: false,
      };

      // Compact label for collision-aware below-node pills; fullLabel shown on hover/selected
      const rawTitle = n.title.trim();
      const keySuffix =
        Boolean(n.node_key) && !rawTitle.includes(n.node_key)
          ? ` (${n.node_key})`
          : "";
      const fullLabel = `${rawTitle}${keySuffix}`;
      const isCluster = isLeafClusterNodeId(n.id);
      const shortLabel =
        isCluster || rawTitle.length <= 10
          ? rawTitle
          : `${rawTitle.slice(0, 9)}…`;

      const nodeLabelColor = isDark ? "#f4f4f5" : "#18181b";
      const isPathNode = highlightedPathIds.includes(n.id);

      const attrs = {
        x,
        y,
        size: vis.size,
        color: vis.color,
        highlighted: vis.highlighted,
        forceLabel: n.id === selectedNodeId || isPathNode || isCluster,
        label: shortLabel,
        fullLabel,
        labelColor: nodeLabelColor,
        nodeType: n.type_name,
      };

      if (hasInGraph) {
        graph.mergeNodeAttributes(n.id, attrs);
      } else {
        graph.addNode(n.id, attrs);
      }
      positionsRef.current.set(n.id, { x, y });
    });

    graph.clearEdges();

    const pathPairSet = new Set<string>();
    for (let i = 0; i < highlightedPathIds.length - 1; i += 1) {
      const a = highlightedPathIds[i];
      const b = highlightedPathIds[i + 1];
      if (a && b) {
        pathPairSet.add(`${a}->${b}`);
        pathPairSet.add(`${b}->${a}`);
      }
    }

    const edgeColorNormal = isDark ? "#71717a" : "#94a3b8";
    const edgeColorDimmed = isDark ? "#3f3f46" : "#cbd5e1";
    const edgeLabelColor = isDark ? "#a1a1aa" : "#64748b";
    const accentBlue = isDark ? "#3b82f6" : "#2563eb";

    edges.forEach((e, idx) => {
      if (!graph.hasNode(e.src_node_id) || !graph.hasNode(e.dst_node_id)) return;
      const inPath = pathPairSet.has(`${e.src_node_id}->${e.dst_node_id}`);
      const touchesSelected =
        Boolean(selectedNodeId) &&
        (e.src_node_id === selectedNodeId || e.dst_node_id === selectedNodeId);
      const edgeKey = `${e.id}-${idx}`;
      if (!graph.hasEdge(edgeKey)) {
        graph.addDirectedEdgeWithKey(edgeKey, e.src_node_id, e.dst_node_id, {
          size: inPath ? 3 : touchesSelected ? 2.4 : 1.5,
          color:
            inPath || touchesSelected
              ? accentBlue
              : selectedNodeId
                ? edgeColorDimmed
                : edgeColorNormal,
          label: translateEdgeTypeLabel(e.link_type, isZh),
          labelColor: edgeLabelColor,
        });
      }
    });

    const effectiveAnchor = anchorNodeId ?? selectedNodeId;
    const egoKey = layoutMode === "EGO" ? (effectiveAnchor ?? "") : "";
    const fingerprint = `${layoutMode}:${layoutRevision}:${egoKey}:${nodes.length}:${edges.length}:${nodes[0]?.id ?? ""}:${nodes[nodes.length - 1]?.id ?? ""}`;
    if (
      nodes.length >= 1 &&
      nodes.length <= 2500 &&
      prevFingerprintRef.current !== fingerprint
    ) {
      prevFingerprintRef.current = fingerprint;
      const computed = computeGraphLayout(
        nodes,
        edges,
        layoutMode,
        effectiveAnchor
      );
      for (const [id, pos] of computed.entries()) {
        if (graph.hasNode(id)) {
          graph.setNodeAttribute(id, "x", pos.x);
          graph.setNodeAttribute(id, "y", pos.y);
          positionsRef.current.set(id, { x: pos.x, y: pos.y });
        }
      }
      if (sigmaRef.current) {
        sigmaRef.current.resize(true);
        sigmaRef.current.refresh();
        if (nodes.length <= 1) {
          sigmaRef.current.getCamera().setState({
            x: 0.5,
            y: 0.5,
            ratio: 1,
            angle: 0,
          });
        } else {
          void sigmaRef.current.getCamera().reset({ duration: 200 });
        }
      }
    } else if (sigmaRef.current) {
      sigmaRef.current.refresh();
    }
    drawFallbackRef.current?.();
  }, [
    anchorNodeId,
    edges,
    graph,
    highlightedPathIds,
    isDark,
    isZh,
    layoutMode,
    layoutRevision,
    neighborIdSet,
    nodes,
    selectedNodeId,
    visualByNodeId,
  ]);

  // Mount Sigma (WebGL2) once with stagePadding & clean label thresholds
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    if (!isWebGl2Supported()) {
      setWebglReady(false);
      return;
    }

    let sigma: Sigma;
    try {
      sigma = new Sigma(graph, container, {
        styles: {
          ...DEFAULT_STYLES,
          nodes: {
            ...DEFAULT_STYLES.nodes,
            labelColor: {
              attribute: "labelColor",
              defaultValue: isDarkRef.current ? "#f4f4f5" : "#18181b",
            },
          },
          edges: {
            ...DEFAULT_STYLES.edges,
            labelColor: {
              attribute: "labelColor",
              defaultValue: isDarkRef.current ? "#a1a1aa" : "#64748b",
            },
          },
        },
        settings: {
          itemSizesReference: "screen",
          autoRescaleContent: "nodes",
          renderLabels: false,
          renderEdgeLabels: false,
          stagePadding: 68,
          allowInvalidContainer: true,
        },
      });
    } catch {
      setWebglReady(false);
      return;
    }

    setWebglReady(true);
    sigmaRef.current = sigma;

    const drawOverlayLabels = () => {
      const overlay = labelOverlayCanvasRef.current;
      const inst = sigmaRef.current;
      if (!overlay || !inst) return;
      const w = container.offsetWidth;
      const h = container.offsetHeight;
      if (w <= 0 || h <= 0) return;

      const dpr = typeof window !== "undefined" ? Math.min(2, window.devicePixelRatio || 1) : 1;
      const targetW = Math.round(w * dpr);
      const targetH = Math.round(h * dpr);
      if (overlay.width !== targetW || overlay.height !== targetH) {
        overlay.width = targetW;
        overlay.height = targetH;
      }

      const ctx = overlay.getContext("2d");
      if (!ctx) return;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);

      const dark = isDarkRef.current;
      const hoveredId = hoveredNodeIdRef.current;
      const selectedId = selectedNodeIdRef.current;
      const pathSet = highlightedPathSetRef.current;

      const fontRegular = '11px -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", sans-serif';
      const fontBold = '600 11px -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", sans-serif';

      const candidates: LabelCandidate[] = [];
      graph.forEachNode((id, attrs) => {
        const gx = Number(attrs.x ?? 0);
        const gy = Number(attrs.y ?? 0);
        const vp = inst.graphToViewport({ x: gx, y: gy });
        if (
          !Number.isFinite(vp.x) ||
          !Number.isFinite(vp.y) ||
          vp.x < -60 ||
          vp.x > w + 60 ||
          vp.y < -40 ||
          vp.y > h + 40
        ) {
          return;
        }
        const isHovered = id === hoveredId;
        const isSelected = id === selectedId;
        const isPath = pathSet.has(id);
        const isCluster = isLeafClusterNodeId(id);
        const rawText = String(
          isHovered || isSelected
            ? (attrs.fullLabel ?? attrs.label ?? id)
            : (attrs.label ?? id)
        );
        ctx.font = isHovered || isSelected || isCluster ? fontBold : fontRegular;
        const textWidth = ctx.measureText(rawText).width;
        const radius = Math.max(4, inst.scaleSize(Number(attrs.size ?? 7)));
        const deg = graph.degree(id);
        const priority = isHovered
          ? 10000
          : isSelected
            ? 5000
            : isPath
              ? 3000
              : isCluster
                ? 2000 + deg
                : deg;
        candidates.push({
          id,
          text: rawText,
          x: vp.x,
          y: vp.y,
          radius,
          textWidth,
          priority,
          isPinned: isHovered,
          isSelected,
          isCluster,
        });
      });

      const placed = placeLabelsWithoutOverlap(candidates, w, h);
      const drawPill = (p: (typeof placed)[number]) => {
        const pillRadius = 4;
        ctx.save();
        ctx.beginPath();
        ctx.moveTo(p.x + pillRadius, p.y);
        ctx.lineTo(p.x + p.width - pillRadius, p.y);
        ctx.quadraticCurveTo(p.x + p.width, p.y, p.x + p.width, p.y + pillRadius);
        ctx.lineTo(p.x + p.width, p.y + p.height - pillRadius);
        ctx.quadraticCurveTo(
          p.x + p.width,
          p.y + p.height,
          p.x + p.width - pillRadius,
          p.y + p.height
        );
        ctx.lineTo(p.x + pillRadius, p.y + p.height);
        ctx.quadraticCurveTo(p.x, p.y + p.height, p.x, p.y + p.height - pillRadius);
        ctx.lineTo(p.x, p.y + pillRadius);
        ctx.quadraticCurveTo(p.x, p.y, p.x + pillRadius, p.y);
        ctx.closePath();

        if (p.isPinned) {
          ctx.shadowColor = dark ? "rgba(0,0,0,0.45)" : "rgba(15,23,42,0.14)";
          ctx.shadowBlur = 8;
          ctx.shadowOffsetY = 2;
        }
        ctx.fillStyle = p.isPinned
          ? dark
            ? "rgba(24, 24, 27, 0.96)"
            : "rgba(255, 255, 255, 0.97)"
          : dark
            ? "rgba(9, 9, 11, 0.82)"
            : "rgba(255, 255, 255, 0.86)";
        ctx.fill();

        if (p.isPinned || p.isSelected || p.isCluster) {
          ctx.shadowColor = "transparent";
          ctx.lineWidth = p.isPinned ? 1.2 : 1;
          ctx.strokeStyle = p.isPinned || p.isSelected
            ? dark
              ? "rgba(59, 130, 246, 0.75)"
              : "rgba(37, 99, 235, 0.55)"
            : dark
              ? "rgba(161, 161, 170, 0.35)"
              : "rgba(148, 163, 184, 0.45)";
          ctx.stroke();
        }
        ctx.restore();

        ctx.font = p.isPinned || p.isSelected || p.isCluster ? fontBold : fontRegular;
        ctx.fillStyle = dark ? "#f4f4f5" : "#18181b";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(p.text, p.centerX, p.centerY + 0.5);
      };

      // Draw regular/selected pills first, then hovered pill on top
      for (const p of placed) {
        if (!p.isPinned) drawPill(p);
      }
      for (const p of placed) {
        if (p.isPinned) drawPill(p);
      }
    };

    drawOverlayLabelsRef.current = drawOverlayLabels;
    sigma.on("afterRender", drawOverlayLabels);

    let draggedNode: string | null = null;
    let isDragging = false;

    sigma.on("enterNode", ({ node }) => {
      hoveredNodeIdRef.current = node;
      drawOverlayLabels();
      if (!isDragging) {
        setCursorMode("grab");
      }
    });

    sigma.on("leaveNode", () => {
      hoveredNodeIdRef.current = null;
      drawOverlayLabels();
      if (!isDragging) {
        setCursorMode("default");
      }
    });

    sigma.on("downNode", ({ node, event, preventSigmaDefault }) => {
      if (
        event.original instanceof MouseEvent &&
        event.original.button !== 0
      ) {
        return;
      }
      preventSigmaDefault();
      setContextMenu(null);
      draggedNode = node;
      isDragging = true;
      setCursorMode("grabbing");
      if (!sigma.getCustomBBox()) {
        sigma.setCustomBBox(sigma.getBBox());
      }
    });

    const captor = sigma.getMouseCaptor();

    captor.on("mousemovebody", (e) => {
      if (!isDragging || !draggedNode) return;
      const pos = sigma.viewportToGraph({ x: e.x, y: e.y });
      graph.setNodeAttribute(draggedNode, "x", pos.x);
      graph.setNodeAttribute(draggedNode, "y", pos.y);
      positionsRef.current.set(draggedNode, { x: pos.x, y: pos.y });
      e.preventSigmaDefault();
      if (e.original instanceof Event) {
        e.original.preventDefault();
        e.original.stopPropagation();
      }
    });

    const finishDrag = () => {
      if (draggedNode) {
        sigma.setCustomBBox(null);
        sigma.refresh();
      }
      draggedNode = null;
      isDragging = false;
      setCursorMode("default");
    };

    captor.on("mouseup", finishDrag);

    sigma.on("clickNode", ({ node }) => {
      setContextMenu(null);
      selectRef.current(node);
    });

    sigma.on("doubleClickNode", ({ node, preventSigmaDefault }) => {
      preventSigmaDefault();
      setContextMenu(null);
      selectRef.current(node);
      expandRef.current?.(node);
    });

    sigma.on("rightClickNode", ({ node, event, preventSigmaDefault }) => {
      preventSigmaDefault();
      const orig = event.original;
      if (orig instanceof MouseEvent) {
        orig.preventDefault();
      }
      const nTitle = String(graph.getNodeAttribute(node, "label") ?? node);
      setContextMenu({
        nodeId: node,
        title: nTitle,
        x: event.x,
        y: event.y,
      });
    });

    sigma.on("clickStage", () => {
      setContextMenu(null);
    });

    // Observe container size changes (sidebar collapse, split-pane drag, summary drawer toggle)
    // so Sigma's WebGL canvas & mouseLayer always match the viewport and re-center immediately.
    let resizeRaf: number | null = null;
    let lastW = container.offsetWidth;
    let lastH = container.offsetHeight;
    const ro = new ResizeObserver(() => {
      const nextW = container.offsetWidth;
      const nextH = container.offsetHeight;
      if (nextW <= 0 || nextH <= 0) return;
      if (nextW === lastW && nextH === lastH) return;
      lastW = nextW;
      lastH = nextH;
      if (resizeRaf !== null) cancelAnimationFrame(resizeRaf);
      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = null;
        if (!sigmaRef.current) return;
        sigmaRef.current.resize(true);
        sigmaRef.current.refresh();
      });
    });
    ro.observe(container);

    return () => {
      drawOverlayLabelsRef.current = null;
      ro.disconnect();
      if (resizeRaf !== null) cancelAnimationFrame(resizeRaf);
      if (fa2Ref.current) {
        fa2Ref.current.kill();
        fa2Ref.current = null;
      }
      sigma.kill();
      sigmaRef.current = null;
    };
  }, [graph]);

  // Manage ForceAtlas2 background layout worker with span-calibrated repulsion
  // so disconnected components relax cleanly instead of collapsing to the origin.
  useEffect(() => {
    if (!webglReady || !sigmaRef.current) return;
    if (fa2Ref.current) {
      fa2Ref.current.kill();
      fa2Ref.current = null;
    }
    if (fa2Running && graph.order > 1) {
      try {
        const inferred = forceAtlas2.inferSettings(graph);
        const fa2 = new FA2Layout(graph, {
          settings: {
            ...inferred,
            linLogMode: true,
            strongGravityMode: true,
            gravity: 0.8,
            scalingRatio: 40,
            adjustSizes: true,
            outboundAttractionDistribution: false,
            barnesHutOptimize: true,
            slowDown: 4,
          },
        });
        fa2.start();
        fa2Ref.current = fa2;
      } catch {
        fa2Ref.current = null;
      }
    }
    return () => {
      if (fa2Ref.current) {
        fa2Ref.current.kill();
        fa2Ref.current = null;
      }
    };
  }, [fa2Running, graph, nodes.length, webglReady]);

  const projectedNodesRef = useRef<
    { id: string; title: string; x: number; y: number; r: number }[]
  >([]);

  // 2D Canvas fallback renderer with collision avoidance and safe edge padding
  useEffect(() => {
    if (webglReady) {
      drawFallbackRef.current = null;
      return;
    }
    const canvas = fallbackCanvasRef.current;
    if (!canvas) return;

    const pathSet = new Set(highlightedPathIds);

    const draw = () => {
      const parent = canvas.parentElement;
      const w = parent ? Math.max(parent.clientWidth, 320) : 640;
      const h = parent ? Math.max(parent.clientHeight, 320) : 500;
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;

      ctx.fillStyle = isDark ? "#09090b" : "#ffffff";
      ctx.fillRect(0, 0, w, h);

      if (nodes.length === 0) {
        projectedNodesRef.current = [];
        projectionRef.current = null;
        return;
      }

      let proj: FallbackProjection;
      if (fallbackDragRef.current) {
        proj = {
          ...fallbackDragRef.current.lockedProj,
          w,
          h,
        };
      } else {
        let minX = Infinity;
        let maxX = -Infinity;
        let minY = Infinity;
        let maxY = -Infinity;
        graph.forEachNode((_id, attrs) => {
          const x = typeof attrs.x === "number" ? attrs.x : 0;
          const y = typeof attrs.y === "number" ? attrs.y : 0;
          minX = Math.min(minX, x);
          maxX = Math.max(maxX, x);
          minY = Math.min(minY, y);
          maxY = Math.max(maxY, y);
        });
        const pad = 88;
        proj = {
          minX,
          spanX: Math.max(maxX - minX, 1),
          minY,
          spanY: Math.max(maxY - minY, 1),
          w,
          h,
          pad,
        };
      }
      projectionRef.current = proj;

      const zoom = fallbackZoomRef.current;
      const cxMid = proj.w / 2;
      const cyMid = proj.h / 2;

      const project = (gx: number, gy: number): [number, number] => {
        if (nodes.length === 1 && !fallbackDragRef.current) {
          return [cxMid, cyMid];
        }
        const rawX =
          proj.pad +
          ((gx - proj.minX) / proj.spanX) * (proj.w - proj.pad * 2);
        const rawY =
          proj.pad +
          ((gy - proj.minY) / proj.spanY) * (proj.h - proj.pad * 2);
        return [
          cxMid + (rawX - cxMid) * zoom,
          cyMid + (rawY - cyMid) * zoom,
        ];
      };

      // Draw edges clearly
      graph.forEachEdge((_eid, attrs, _src, _dst, srcAttrs, dstAttrs) => {
        const [x1, y1] = project(
          Number(srcAttrs.x ?? 0),
          Number(srcAttrs.y ?? 0)
        );
        const [x2, y2] = project(
          Number(dstAttrs.x ?? 0),
          Number(dstAttrs.y ?? 0)
        );
        ctx.strokeStyle = String(attrs.color ?? "#94a3b8");
        ctx.lineWidth = Number(attrs.size ?? 1.5);
        ctx.beginPath();
        ctx.moveTo(x1, y1);
        ctx.lineTo(x2, y2);
        ctx.stroke();
      });

      const nextProjected: {
        id: string;
        title: string;
        x: number;
        y: number;
        r: number;
      }[] = [];

      const occupiedBoxes: { x1: number; y1: number; x2: number; y2: number }[] =
        [];

      graph.forEachNode((id, attrs) => {
        const [px, py] = project(Number(attrs.x ?? 0), Number(attrs.y ?? 0));
        const r = Number(attrs.size ?? 7);
        const title = String(attrs.label ?? id);
        const fillColor = String(attrs.color ?? "#2563eb");
        const isSel = id === selectedNodeId;
        const inPath = pathSet.has(id);
        const isCluster = isLeafClusterNodeId(id);
        nextProjected.push({ id, title, x: px, y: py, r });

        if (isCluster) {
          ctx.save();
          ctx.setLineDash([4, 3]);
          ctx.strokeStyle = fillColor;
          ctx.lineWidth = 1.6;
          ctx.beginPath();
          ctx.arc(px, py, r + 4, 0, Math.PI * 2);
          ctx.stroke();
          ctx.restore();
        }

        if (isSel || inPath) {
          ctx.save();
          ctx.globalAlpha = 0.22;
          ctx.fillStyle = fillColor;
          ctx.beginPath();
          ctx.arc(px, py, r + 6, 0, Math.PI * 2);
          ctx.fill();
          ctx.restore();
        }

        ctx.fillStyle = fillColor;
        ctx.beginPath();
        ctx.arc(px, py, r, 0, Math.PI * 2);
        ctx.fill();

        if (isSel || inPath) {
          ctx.strokeStyle = isDark ? "#fafafa" : "#09090b";
          ctx.lineWidth = 2;
          ctx.beginPath();
          ctx.arc(px, py, r + 2, 0, Math.PI * 2);
          ctx.stroke();
        }

        // Collision-aware label rendering with safe horizontal clamping
        ctx.font = isSel || isCluster ? "600 11px sans-serif" : "11px sans-serif";
        const textW = ctx.measureText(title).width;
        const clampedX = Math.max(
          textW / 2 + 8,
          Math.min(w - textW / 2 - 8, px)
        );
        const labelY = py + r + 13;
        const box = {
          x1: clampedX - textW / 2 - 4,
          y1: labelY - 12,
          x2: clampedX + textW / 2 + 4,
          y2: labelY + 4,
        };
        const collides = occupiedBoxes.some(
          (b) =>
            !(
              box.x2 < b.x1 ||
              box.x1 > b.x2 ||
              box.y2 < b.y1 ||
              box.y1 > b.y2
            )
        );

        if (isSel || inPath || isCluster || !collides) {
          occupiedBoxes.push(box);
          ctx.fillStyle = isDark ? "#f4f4f5" : "#18181b";
          ctx.textAlign = "center";
          ctx.fillText(title, clampedX, labelY);
        }
      });
      projectedNodesRef.current = nextProjected;
    };

    drawFallbackRef.current = draw;
    draw();
    const ro = new ResizeObserver(draw);
    if (canvas.parentElement) ro.observe(canvas.parentElement);
    return () => {
      drawFallbackRef.current = null;
      ro.disconnect();
    };
  }, [
    edges,
    graph,
    highlightedPathIds,
    isDark,
    neighborIdSet,
    nodes,
    selectedNodeId,
    visualByNodeId,
    webglReady,
  ]);

  const handleZoomIn = () => {
    if (sigmaRef.current) {
      void sigmaRef.current.getCamera().zoomIn({ duration: 180 });
    } else {
      fallbackZoomRef.current = Math.min(4, fallbackZoomRef.current * 1.25);
      drawFallbackRef.current?.();
    }
  };

  const handleZoomOut = () => {
    if (sigmaRef.current) {
      void sigmaRef.current.getCamera().zoomOut({ duration: 180 });
    } else {
      fallbackZoomRef.current = Math.max(0.25, fallbackZoomRef.current / 1.25);
      drawFallbackRef.current?.();
    }
  };

  const handleFitView = () => {
    if (sigmaRef.current) {
      sigmaRef.current.resize(true);
      sigmaRef.current.refresh();
      void sigmaRef.current.getCamera().reset({ duration: 220 });
    } else {
      fallbackZoomRef.current = 1;
      drawFallbackRef.current?.();
    }
  };

  const handleToggleFullscreen = () => {
    const el = wrapperRef.current;
    if (!el || typeof document === "undefined") return;
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => {});
    } else {
      void el.requestFullscreen?.().catch(() => {});
    }
  };

  const hitTestFallbackCanvas = (
    clientX: number,
    clientY: number
  ): {
    hit: { id: string; title: string; x: number; y: number; r: number } | null;
    localX: number;
    localY: number;
    canvasX: number;
    canvasY: number;
  } => {
    const canvas = fallbackCanvasRef.current;
    if (!canvas) {
      return { hit: null, localX: 0, localY: 0, canvasX: 0, canvasY: 0 };
    }
    const rect = canvas.getBoundingClientRect();
    const localX = clientX - rect.left;
    const localY = clientY - rect.top;
    const scaleX = rect.width > 0 ? canvas.width / rect.width : 1;
    const scaleY = rect.height > 0 ? canvas.height / rect.height : 1;
    const cx = localX * scaleX;
    const cy = localY * scaleY;

    const list = projectedNodesRef.current;
    for (let i = list.length - 1; i >= 0; i -= 1) {
      const item = list[i];
      if (!item) continue;
      const dist = Math.hypot(cx - item.x, cy - item.y);
      if (dist <= Math.max(item.r + 4, 12)) {
        return { hit: item, localX, localY, canvasX: cx, canvasY: cy };
      }
    }
    return { hit: null, localX, localY, canvasX: cx, canvasY: cy };
  };

  const cursorClass =
    cursorMode === "grabbing"
      ? "cursor-grabbing"
      : cursorMode === "grab"
        ? "cursor-grab"
        : "cursor-default";

  return (
    <div
      ref={wrapperRef}
      className={cn(
        "relative w-full flex-1 min-h-[360px] bg-background overflow-hidden",
        cursorClass,
        className
      )}
      data-testid={testId}
      onContextMenu={(e) => e.preventDefault()}
    >
      {webglReady ? (
        <>
          <div ref={containerRef} className={cn("w-full h-full", cursorClass)} />
          <canvas
            ref={labelOverlayCanvasRef}
            className="pointer-events-none absolute inset-0 z-[2] w-full h-full"
            data-testid="graph-label-overlay"
          />
        </>
      ) : (
        <canvas
          ref={fallbackCanvasRef}
          className={cn("w-full h-full block", cursorClass)}
          onWheel={(e) => {
            e.preventDefault();
            const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
            fallbackZoomRef.current = Math.min(
              4,
              Math.max(0.25, fallbackZoomRef.current * factor)
            );
            drawFallbackRef.current?.();
          }}
          onMouseDown={(e) => {
            if (e.button !== 0) return;
            const { hit } = hitTestFallbackCanvas(e.clientX, e.clientY);
            if (hit && projectionRef.current) {
              setContextMenu(null);
              const lockedProj =
                nodes.length === 1
                  ? {
                      ...projectionRef.current,
                      minX: -100,
                      spanX: 200,
                      minY: -100,
                      spanY: 200,
                    }
                  : projectionRef.current;
              fallbackDragRef.current = {
                nodeId: hit.id,
                lockedProj,
                moved: false,
              };
              setCursorMode("grabbing");
            }
          }}
          onMouseMove={(e) => {
            const drag = fallbackDragRef.current;
            if (drag) {
              const { canvasX, canvasY } = hitTestFallbackCanvas(
                e.clientX,
                e.clientY
              );
              const lp = drag.lockedProj;
              const usableW = Math.max(1, lp.w - lp.pad * 2);
              const usableH = Math.max(1, lp.h - lp.pad * 2);
              const gx = lp.minX + ((canvasX - lp.pad) / usableW) * lp.spanX;
              const gy = lp.minY + ((canvasY - lp.pad) / usableH) * lp.spanY;
              drag.moved = true;
              if (graph.hasNode(drag.nodeId)) {
                graph.setNodeAttribute(drag.nodeId, "x", gx);
                graph.setNodeAttribute(drag.nodeId, "y", gy);
                positionsRef.current.set(drag.nodeId, { x: gx, y: gy });
                drawFallbackRef.current?.();
              }
              return;
            }
            const { hit } = hitTestFallbackCanvas(e.clientX, e.clientY);
            setCursorMode(hit ? "grab" : "default");
          }}
          onMouseUp={() => {
            if (fallbackDragRef.current) {
              fallbackDragRef.current = null;
              setCursorMode("grab");
            }
          }}
          onMouseLeave={() => {
            if (fallbackDragRef.current) {
              fallbackDragRef.current = null;
            }
            setCursorMode("default");
          }}
          onClick={(e) => {
            const { hit } = hitTestFallbackCanvas(e.clientX, e.clientY);
            setContextMenu(null);
            if (hit) {
              selectRef.current(hit.id);
            }
          }}
          onDoubleClick={(e) => {
            const { hit } = hitTestFallbackCanvas(e.clientX, e.clientY);
            setContextMenu(null);
            if (hit) {
              selectRef.current(hit.id);
              expandRef.current?.(hit.id);
            }
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            const { hit, localX, localY } = hitTestFallbackCanvas(
              e.clientX,
              e.clientY
            );
            if (hit && (onExpandNode || onSetPathEndpoint)) {
              setContextMenu({
                nodeId: hit.id,
                title: hit.title,
                x: localX,
                y: localY,
              });
            } else {
              setContextMenu(null);
            }
          }}
        />
      )}

      {/* Floating Viewport Controls (Zoom In / Zoom Out / Fit / Fullscreen) */}
      <div
        className="absolute right-3 bottom-3 z-10 inline-flex items-center gap-0.5 rounded-md border border-border bg-card/95 backdrop-blur-xs shadow-xs p-0.5"
        data-testid="graph-viewport-controls"
      >
        <button
          type="button"
          onClick={handleZoomIn}
          title={tx("放大", "Zoom in")}
          aria-label={tx("放大", "Zoom in")}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:text-foreground hover:bg-hover-bg active:bg-active-bg transition-colors cursor-pointer"
        >
          <ZoomIn className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={handleZoomOut}
          title={tx("缩小", "Zoom out")}
          aria-label={tx("缩小", "Zoom out")}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:text-foreground hover:bg-hover-bg active:bg-active-bg transition-colors cursor-pointer"
        >
          <ZoomOut className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={handleFitView}
          title={tx("适应画布", "Fit view")}
          aria-label={tx("适应画布", "Fit view")}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:text-foreground hover:bg-hover-bg active:bg-active-bg transition-colors cursor-pointer"
        >
          <LocateFixed className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={handleToggleFullscreen}
          title={
            isFullscreen ? tx("退出全屏", "Exit fullscreen") : tx("全屏", "Fullscreen")
          }
          aria-label={
            isFullscreen ? tx("退出全屏", "Exit fullscreen") : tx("全屏", "Fullscreen")
          }
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:text-foreground hover:bg-hover-bg active:bg-active-bg transition-colors cursor-pointer"
        >
          {isFullscreen ? (
            <Minimize2 className="h-3.5 w-3.5" />
          ) : (
            <Maximize2 className="h-3.5 w-3.5" />
          )}
        </button>
      </div>

      {contextMenu && (onExpandNode || onSetPathEndpoint) && (() => {
        const maxMenuX = Math.max(8, (wrapperRef.current?.clientWidth ?? 480) - 204);
        const maxMenuY = Math.max(8, (wrapperRef.current?.clientHeight ?? 400) - 148);
        return (
        <div
          style={{
            left: `${Math.max(8, Math.min(contextMenu.x, maxMenuX))}px`,
            top: `${Math.max(8, Math.min(contextMenu.y, maxMenuY))}px`,
          }}
          className="absolute z-20 w-48 rounded-md border border-border bg-card shadow-lg p-1.5 text-xs space-y-1"
          data-testid="graph-context-menu"
        >
          <div className="px-2 py-1 font-medium truncate border-b border-border">
            {contextMenu.title}
          </div>
          {onExpandNode && (
            <button
              type="button"
              onClick={() => {
                onExpandNode(contextMenu.nodeId);
                setContextMenu(null);
              }}
              className="w-full text-left rounded-md px-2 py-1 hover:bg-hover-bg cursor-pointer"
            >
              {tx("展开 1 跳邻居", "Expand 1-Hop")}
            </button>
          )}
          {onSetPathEndpoint && (
            <>
              <button
                type="button"
                onClick={() => {
                  onSetPathEndpoint("from", contextMenu.nodeId);
                  setContextMenu(null);
                }}
                className="w-full text-left rounded-md px-2 py-1 hover:bg-hover-bg cursor-pointer"
              >
                {tx("设为路径起点", "Set Path Start")}
              </button>
              <button
                type="button"
                onClick={() => {
                  onSetPathEndpoint("to", contextMenu.nodeId);
                  setContextMenu(null);
                }}
                className="w-full text-left rounded-md px-2 py-1 hover:bg-hover-bg text-xblue cursor-pointer"
              >
                {tx("设为路径终点", "Set Path End")}
              </button>
            </>
          )}
        </div>
        );
      })()}
    </div>
  );
}
