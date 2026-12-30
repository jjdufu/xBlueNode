import { useEffect, useMemo, useRef, useState } from "react";
import { Network } from "lucide-react";
import { useI18n } from "@/i18n";
import { useTheme } from "@/lib/theme";
import { getChartSurfaceTokens } from "@/lib/chartTheme";
import type { AxqlGraphNode, AxqlGraphPayload } from "@/lib/api/analytics";
import {
  Graph,
  ensureG6ReactExtension,
  type EdgeData,
  type GraphOptions,
  type NodeData,
} from "@/components/graph/g6Engine";
import { Badge, Card, EmptyState } from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface AxqlGraphSurfaceProps {
  graph: AxqlGraphPayload | null | undefined;
  highlightedNodeIds?: ReadonlySet<string>;
}

export function AxqlGraphSurface({
  graph,
  highlightedNodeIds,
}: AxqlGraphSurfaceProps) {
  ensureG6ReactExtension();

  const { tx, fmtNum } = useI18n();
  const { isDark } = useTheme();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const graphInstanceRef = useRef<Graph | null>(null);
  const [focusedNodeId, setFocusedNodeId] = useState<string | null>(null);
  const focusedRef = useRef<string | null>(null);
  focusedRef.current = focusedNodeId;

  const nodes = useMemo(
    () => (Array.isArray(graph?.nodes) ? graph.nodes : []),
    [graph?.nodes]
  );
  const links = useMemo(
    () => (Array.isArray(graph?.links) ? graph.links : []),
    [graph?.links]
  );

  const nodeById = useMemo(() => {
    const m = new Map<string, AxqlGraphNode>();
    for (const n of nodes) {
      m.set(n.id, n);
    }
    return m;
  }, [nodes]);

  const focusedNode = focusedNodeId ? (nodeById.get(focusedNodeId) ?? null) : null;

  useEffect(() => {
    const el = containerRef.current;
    if (!el || nodes.length === 0) return;

    const width = Math.max(280, el.clientWidth || 560);
    const height = Math.max(220, el.clientHeight || 280);
    const edgeColor = isDark ? "#71717a" : "#94a3b8";

    const g6Nodes: NodeData[] = nodes.map((n) => ({
      id: n.id,
      data: {
        typeName: n.type_name,
        nodeKey: n.node_key,
        title: n.title,
        alias: n.alias,
      },
    }));

    const g6Edges: EdgeData[] = links
      .filter((lk) => nodeById.has(lk.source) && nodeById.has(lk.target))
      .map((lk, idx) => ({
        id: `axql-edge-${idx}-${lk.source}-${lk.target}-${lk.link_type}`,
        source: lk.source,
        target: lk.target,
        style: {
          stroke: edgeColor,
          lineWidth: 1.5,
          endArrow: true,
          labelText: lk.link_type,
          labelFontSize: 9.5,
          labelFill: getChartSurfaceTokens(isDark).subtext,
          labelBackground: true,
          labelBackgroundFill: getChartSurfaceTokens(isDark).tooltipBg,
          labelBackgroundOpacity: 0.9,
          labelBackgroundRadius: 3,
          labelPadding: [1, 4],
        },
      }));

    const options: GraphOptions = {
      container: el,
      width,
      height,
      animation: false,
      autoFit: nodes.length > 1 ? "view" : "center",
      padding: [20, 24, 20, 24],
      layout: {
        type: "antv-dagre",
        rankdir: "LR",
        nodesep: 28,
        ranksep: 110,
      },
      data: {
        nodes: g6Nodes,
        edges: g6Edges,
      },
      node: {
        type: "react-node",
        style: {
          size: [164, 50],
          dx: -82,
          dy: -25,
          component: (datum: NodeData) => {
            const item = nodeById.get(String(datum.id));
            if (!item) return <div />;
            const isSelected = focusedRef.current === item.id;
            const isHighlighted = Boolean(highlightedNodeIds?.has(item.id));
            return (
              <div
                onClick={(ev) => {
                  ev.stopPropagation();
                  setFocusedNodeId((prev) =>
                    prev === item.id ? null : item.id
                  );
                }}
                style={{ width: "164px" }}
                className={cn(
                  "rounded-md border bg-card px-2.5 py-1.5 text-xs shadow-2xs select-none cursor-pointer",
                  isSelected || isHighlighted
                    ? "border-xblue ring-2 ring-xblue/30"
                    : "border-border hover:border-xblue/60"
                )}
              >
                <div className="flex items-center justify-between gap-1 text-[10px] text-xblue font-mono-tech">
                  <span className="truncate">{item.type_name}</span>
                  {item.alias && (
                    <span className="text-muted-foreground">({item.alias})</span>
                  )}
                </div>
                <div className="truncate font-semibold text-[11px] text-foreground mt-0.5">
                  {item.title || item.node_key}
                </div>
              </div>
            );
          },
        },
      },
      edge: {
        type: "cubic-horizontal",
      },
      behaviors: ["drag-canvas", "zoom-canvas", "drag-element"],
    };

    const g6 = new Graph(options);
    graphInstanceRef.current = g6;
    const renderPromise = g6.render().catch(() => {});

    const ro = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry || !graphInstanceRef.current) return;
      const nextW = Math.max(240, Math.round(entry.contentRect.width));
      const nextH = Math.max(200, Math.round(entry.contentRect.height));
      try {
        graphInstanceRef.current.resize(nextW, nextH);
      } catch {
        // Ignore teardown resize
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      if (graphInstanceRef.current === g6) {
        graphInstanceRef.current = null;
      }
      void renderPromise.finally(() => {
        try {
          g6.destroy();
        } catch {
          // Safe teardown guard
        }
      });
    };
  }, [highlightedNodeIds, isDark, links, nodeById, nodes]);

  return (
    <Card
      className="flex h-full min-h-[260px] flex-col overflow-hidden"
      data-testid="axql-graph-surface"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-3 py-2 text-xs shrink-0">
        <div className="flex items-center gap-1.5 font-semibold">
          <Network className="h-3.5 w-3.5 text-xblue" />
          <span>{tx("命中子图拓扑", "Matched Subgraph Topology")}</span>
        </div>
        <div className="flex items-center gap-1.5 font-mono-tech text-[11px]">
          <Badge variant="outline" data-testid="axql-graph-counts-badge">
            {tx(
              `${fmtNum(nodes.length, 0)} 节点 · ${fmtNum(links.length, 0)} 关系`,
              `${fmtNum(nodes.length, 0)} nodes · ${fmtNum(links.length, 0)} links`
            )}
          </Badge>
          {focusedNode && (
            <Badge variant="xblue" data-testid="axql-focused-node-badge">
              {focusedNode.type_name}:{focusedNode.node_key}
            </Badge>
          )}
        </div>
      </div>

      {nodes.length === 0 ? (
        <div className="flex-1 flex items-center justify-center p-4">
          <EmptyState
            title={tx(
              "运行 SELECT GRAPH 查询以渲染诱导子图拓扑",
              "Run a SELECT GRAPH query to render topology"
            )}
          />
        </div>
      ) : (
        <div className="flex-1 min-h-0 flex flex-col">
          <div className="flex flex-wrap gap-1 border-b border-border/60 bg-muted/20 px-2.5 py-1.5 shrink-0">
            {nodes.slice(0, 12).map((n) => (
              <button
                key={n.id}
                type="button"
                data-testid={`axql-graph-node-${n.id}`}
                onClick={() =>
                  setFocusedNodeId((prev) => (prev === n.id ? null : n.id))
                }
                className={cn(
                  "rounded border px-2 py-0.5 font-mono-tech text-[10px] transition-colors cursor-pointer",
                  focusedNodeId === n.id || highlightedNodeIds?.has(n.id)
                    ? "border-xblue bg-xblue-soft text-xblue font-semibold"
                    : "border-border bg-background text-foreground/85 hover:border-xblue/50"
                )}
              >
                {n.type_name}:{n.title || n.node_key}
              </button>
            ))}
          </div>
          <div
            ref={containerRef}
            data-testid="axql-g6-canvas"
            className="flex-1 min-h-[210px] w-full"
          />
        </div>
      )}
    </Card>
  );
}

export default AxqlGraphSurface;
