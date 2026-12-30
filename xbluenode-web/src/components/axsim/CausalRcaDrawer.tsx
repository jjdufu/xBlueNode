import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import {
  Activity,
  GitFork,
  Play,
  Plus,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { analyticsApi, type CatalogDatasetNode } from "@/lib/api/analytics";
import {
  axsimApi,
  type CausalDagEdge,
  type CausalRcaResponse,
  type InfluenceDiagramResponse,
  type SandboxGraphLink,
  type SandboxGraphNode,
} from "@/lib/api/axsim";
import type { CausalRunKind } from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
  Input,
  NumberInput,
  SegmentedControl,
  Select,
  Tabs,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { getChartPalette, getChartSurfaceTokens } from "@/lib/chartTheme";
import { CAUSAL_RCA_KINDS, translateV7SimFlowEnum } from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";
import { useTheme } from "@/lib/theme";

export interface CausalRcaDrawerProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly nodes: SandboxGraphNode[];
  readonly links: SandboxGraphLink[];
  readonly subgraphSlug?: string;
}

type RcaDrawerTab = "rca" | "influence";
type RcaDataSource = "LAKE" | "SNAPSHOT";
type RcaRunMode = Extract<
  CausalRunKind,
  "RCA_ANOMALY" | "RCA_DISTRIBUTION_SHIFT"
>;

const DEFAULT_INFLUENCE_SPEC = {
  chance_nodes: [
    {
      name: "demand_surge",
      states: ["normal", "surge"],
      cpt: [0.65, 0.35],
    },
  ],
  decision_nodes: [
    {
      name: "reserve_capacity",
      states: ["hold", "expand"],
      parents: ["demand_surge"],
    },
  ],
  utility_nodes: [
    {
      name: "net_benefit",
      parents: ["demand_surge", "reserve_capacity"],
      table: {
        entries: [
          { demand_surge: "normal", reserve_capacity: "hold", value: 12.0 },
          { demand_surge: "normal", reserve_capacity: "expand", value: 4.0 },
          { demand_surge: "surge", reserve_capacity: "hold", value: -15.0 },
          { demand_surge: "surge", reserve_capacity: "expand", value: 18.0 },
        ],
      },
    },
  ],
};

function canReach(
  adj: ReadonlyMap<string, ReadonlySet<string>>,
  start: string,
  goal: string
): boolean {
  const visited = new Set<string>([start]);
  const stack: string[] = [start];
  while (stack.length > 0) {
    const cur = stack.pop();
    if (!cur) continue;
    const nexts = adj.get(cur);
    if (!nexts) continue;
    for (const nxt of nexts) {
      if (nxt === goal) return true;
      if (!visited.has(nxt)) {
        visited.add(nxt);
        stack.push(nxt);
      }
    }
  }
  return false;
}

function deriveDagEdgesFromSandbox(
  nodes: SandboxGraphNode[],
  links: SandboxGraphLink[]
): CausalDagEdge[] {
  const labelById = new Map<string, string>();
  for (const n of nodes) {
    labelById.set(n.id, n.node_key || n.title || n.id);
  }
  const seen = new Set<string>();
  const adj = new Map<string, Set<string>>();
  const edges: CausalDagEdge[] = [];
  for (const link of links) {
    const src = labelById.get(link.src_node_id);
    const dst = labelById.get(link.dst_node_id);
    if (!src || !dst || src === dst) continue;
    const key = `${src}->${dst}`;
    if (seen.has(key)) continue;
    // Maintain strict DAG acyclicity required by DoWhy-GCM
    if (canReach(adj, dst, src)) continue;
    seen.add(key);
    const set = adj.get(src) ?? new Set<string>();
    set.add(dst);
    adj.set(src, set);
    edges.push({ src, dst });
    if (edges.length >= 32) break;
  }
  if (edges.length > 0) return edges;
  return [
    { src: "A", dst: "B" },
    { src: "B", dst: "C" },
    { src: "D", dst: "C" },
  ];
}

function buildSampleSnapshots(dagNodes: readonly string[]): {
  baseline: Array<Record<string, number>>;
  anomaly: Array<Record<string, number>>;
} {
  const keys = dagNodes.length > 0 ? dagNodes : ["A", "B", "C", "D"];
  const baseline: Array<Record<string, number>> = [];
  for (let i = 0; i < 16; i += 1) {
    const row: Record<string, number> = {};
    keys.forEach((k, idx) => {
      const wave =
        Math.sin((i + 1) * (0.65 + idx * 0.17)) * 1.4 +
        (((i * (idx + 3)) % 5) - 2) * 0.25;
      row[k] = Number((10 + idx * 2 + wave).toFixed(3));
    });
    baseline.push(row);
  }
  const anomaly: Array<Record<string, number>> = [];
  for (let i = 0; i < 6; i += 1) {
    const row: Record<string, number> = {};
    keys.forEach((k, idx) => {
      const shift = idx === 0 ? 6.0 : idx === keys.length - 1 ? 9.5 : 4.2;
      const jitter = Math.cos((i + 1) * (0.5 + idx * 0.2)) * 0.35;
      row[k] = Number((10 + idx * 2 + shift + i * 0.2 + jitter).toFixed(3));
    });
    anomaly.push(row);
  }
  return { baseline, anomaly };
}

function parseRowArrayJson(
  raw: string
): Array<Record<string, number>> | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return null;
    const rows: Array<Record<string, number>> = [];
    for (const item of parsed) {
      if (typeof item !== "object" || item === null || Array.isArray(item)) {
        return null;
      }
      const clean: Record<string, number> = {};
      for (const [k, v] of Object.entries(item as Record<string, unknown>)) {
        if (typeof v === "number" && Number.isFinite(v)) {
          clean[k] = v;
        }
      }
      rows.push(clean);
    }
    return rows;
  } catch {
    return null;
  }
}

export function CausalRcaDrawer({
  open,
  onClose,
  nodes,
  links,
  subgraphSlug = "main",
}: CausalRcaDrawerProps) {
  const { tx, locale, fmtNum } = useI18n();
  const { isDark } = useTheme();
  const { can } = usePrincipal();
  const canSimRun = can("SIM_RUN");

  const [activeTab, setActiveTab] = useState<RcaDrawerTab>("rca");

  // RCA Tab state
  const [rcaMode, setRcaMode] = useState<RcaRunMode>("RCA_ANOMALY");
  const [dagEdges, setDagEdges] = useState<CausalDagEdge[]>([]);
  const [newEdgeSrc, setNewEdgeSrc] = useState("");
  const [newEdgeDst, setNewEdgeDst] = useState("");
  const [targetNode, setTargetNode] = useState("");
  const [dataSource, setDataSource] = useState<RcaDataSource>("SNAPSHOT");
  const [datasets, setDatasets] = useState<CatalogDatasetNode[]>([]);
  const [lakeTable, setLakeTable] = useState("");
  const [baselineJson, setBaselineJson] = useState("[]");
  const [anomalyJson, setAnomalyJson] = useState("[]");
  const [randomSeed, setRandomSeed] = useState<number>(42);
  const [rcaRunning, setRcaRunning] = useState(false);
  const [rcaError, setRcaError] = useState<string | null>(null);
  const [rcaResult, setRcaResult] = useState<CausalRcaResponse | null>(null);

  // Influence Tab state
  const [diagramSpecJson, setDiagramSpecJson] = useState(() =>
    JSON.stringify(DEFAULT_INFLUENCE_SPEC, null, 2)
  );
  const [evidenceJson, setEvidenceJson] = useState("{}");
  const [influenceRunning, setInfluenceRunning] = useState(false);
  const [influenceError, setInfluenceError] = useState<string | null>(null);
  const [influenceResult, setInfluenceResult] =
    useState<InfluenceDiagramResponse | null>(null);

  const waterfallRef = useRef<HTMLDivElement | null>(null);
  const waterfallChartRef = useRef<echarts.ECharts | null>(null);

  const dagNodeNames = useMemo(() => {
    const ordered: string[] = [];
    const seen = new Set<string>();
    for (const e of dagEdges) {
      if (e.src && !seen.has(e.src)) {
        seen.add(e.src);
        ordered.push(e.src);
      }
      if (e.dst && !seen.has(e.dst)) {
        seen.add(e.dst);
        ordered.push(e.dst);
      }
    }
    return ordered;
  }, [dagEdges]);

  const resetRcaFromSandbox = useCallback(() => {
    const derived = deriveDagEdgesFromSandbox(nodes, links);
    setDagEdges(derived);
    const ordered: string[] = [];
    const seen = new Set<string>();
    for (const e of derived) {
      if (!seen.has(e.src)) {
        seen.add(e.src);
        ordered.push(e.src);
      }
      if (!seen.has(e.dst)) {
        seen.add(e.dst);
        ordered.push(e.dst);
      }
    }
    const lastSink = derived[derived.length - 1]?.dst ?? ordered[0] ?? "C";
    setTargetNode(lastSink);
    const sample = buildSampleSnapshots(ordered);
    setBaselineJson(JSON.stringify(sample.baseline, null, 2));
    setAnomalyJson(JSON.stringify(sample.anomaly, null, 2));
  }, [links, nodes]);

  useEffect(() => {
    if (!open) return;
    resetRcaFromSandbox();
    setRcaError(null);
    setInfluenceError(null);
    let cancelled = false;
    void (async () => {
      try {
        const cat = await analyticsApi.getCatalog();
        const list = Array.isArray(cat?.datasets) ? cat.datasets : [];
        if (!cancelled) {
          setDatasets(list);
          if (list.length > 0) {
            setLakeTable((prev) => prev || list[0].lake_table);
          }
        }
      } catch {
        // Ignore offline catalog
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, resetRcaFromSandbox]);

  const handleAddEdge = () => {
    const s = newEdgeSrc.trim();
    const d = newEdgeDst.trim();
    if (!s || !d || s === d) return;
    setDagEdges((prev) => {
      if (prev.some((e) => e.src === s && e.dst === d)) return prev;
      return [...prev, { src: s, dst: d }];
    });
    setNewEdgeSrc("");
    setNewEdgeDst("");
  };

  const handleRunRca = async () => {
    if (!canSimRun) return;
    if (dagEdges.length === 0) {
      setRcaError(tx("至少配置一条因果边", "At least one DAG edge is required"));
      return;
    }
    if (!targetNode.trim()) {
      setRcaError(tx("请指定异常目标节点", "Target node is required"));
      return;
    }

    let baselineRows: Array<Record<string, number>> | undefined;
    let anomalyRows: Array<Record<string, number>> | undefined;
    if (dataSource === "SNAPSHOT") {
      const parsedBase = parseRowArrayJson(baselineJson);
      const parsedAnom = parseRowArrayJson(anomalyJson);
      if (!parsedBase || !parsedAnom) {
        setRcaError(
          tx(
            "基线与异常快照须为数值对象数组 JSON",
            "Baseline and anomaly snapshots must be JSON arrays of numeric records"
          )
        );
        return;
      }
      baselineRows = parsedBase;
      anomalyRows = parsedAnom;
    } else if (!lakeTable.trim()) {
      setRcaError(tx("请选择数据湖表", "Lake table is required"));
      return;
    }

    setRcaRunning(true);
    setRcaError(null);
    try {
      const resp = await axsimApi.causalRca({
        subgraph_slug: subgraphSlug,
        run_kind: rcaMode,
        dag_edges: dagEdges,
        target_node: targetNode.trim(),
        ...(dataSource === "LAKE"
          ? { lake_table: lakeTable.trim() }
          : { baseline_rows: baselineRows, anomaly_rows: anomalyRows }),
        random_seed: Math.max(0, Math.trunc(randomSeed)),
      });
      setRcaResult(resp);
    } catch (err) {
      setRcaError(err instanceof Error ? err.message : String(err));
    } finally {
      setRcaRunning(false);
    }
  };

  const handleRunInfluence = async () => {
    if (!canSimRun) return;
    let specObj: Record<string, unknown>;
    let evidenceObj: Record<string, string> = {};
    try {
      const parsed: unknown = JSON.parse(diagramSpecJson);
      if (
        typeof parsed !== "object" ||
        parsed === null ||
        Array.isArray(parsed)
      ) {
        setInfluenceError(
          tx("影响图规格须为 JSON 对象", "Diagram spec must be a JSON object")
        );
        return;
      }
      specObj = parsed as Record<string, unknown>;
    } catch (err) {
      setInfluenceError(
        err instanceof Error
          ? err.message
          : tx("影响图 JSON 语法错误", "Invalid diagram spec JSON")
      );
      return;
    }

    try {
      const parsedEv: unknown = JSON.parse(evidenceJson.trim() || "{}");
      if (
        typeof parsedEv !== "object" ||
        parsedEv === null ||
        Array.isArray(parsedEv)
      ) {
        setInfluenceError(
          tx("证据状态须为键值 JSON 对象", "Evidence must be a JSON object")
        );
        return;
      }
      for (const [k, v] of Object.entries(
        parsedEv as Record<string, unknown>
      )) {
        evidenceObj[k] = String(v);
      }
    } catch (err) {
      setInfluenceError(
        err instanceof Error
          ? err.message
          : tx("证据 JSON 语法错误", "Invalid evidence JSON")
      );
      return;
    }

    setInfluenceRunning(true);
    setInfluenceError(null);
    try {
      const resp = await axsimApi.causalInfluence({
        subgraph_slug: subgraphSlug,
        diagram_spec: specObj,
        evidence: evidenceObj,
      });
      setInfluenceResult(resp);
    } catch (err) {
      setInfluenceError(err instanceof Error ? err.message : String(err));
    } finally {
      setInfluenceRunning(false);
    }
  };

  // ECharts waterfall bar chart for RCA attributions
  const sortedAttributions = useMemo(() => {
    if (!rcaResult?.attributions) return [];
    return [...rcaResult.attributions].sort(
      (a, b) => Math.abs(b.contribution) - Math.abs(a.contribution)
    );
  }, [rcaResult]);

  useEffect(() => {
    if (!open || activeTab !== "rca" || sortedAttributions.length === 0) {
      return;
    }
    const el = waterfallRef.current;
    if (!el) return;
    const chart = echarts.init(el, undefined, {
      width: el.clientWidth > 0 ? el.clientWidth : 480,
      height: el.clientHeight > 0 ? el.clientHeight : 240,
    });
    waterfallChartRef.current = chart;

    const ro = new ResizeObserver(() => {
      if (!chart.isDisposed() && el.clientWidth > 0 && el.clientHeight > 0) {
        chart.resize({ width: el.clientWidth, height: el.clientHeight });
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      waterfallChartRef.current = null;
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore zero-size dispose errors
      }
    };
  }, [activeTab, open, sortedAttributions.length]);

  useEffect(() => {
    const chart = waterfallChartRef.current;
    if (!chart || chart.isDisposed() || sortedAttributions.length === 0) return;

    const surface = getChartSurfaceTokens(isDark);
    const palette = getChartPalette(isDark);
    const fgColor = surface.text;
    const mutedColor = surface.subtext;
    const gridBorder = surface.axisLine;
    const splitBorder = surface.splitLine;
    const cardBg = surface.tooltipBg;
    const tooltipBorder = surface.tooltipBorder;
    const posBlue = palette[0] ?? (isDark ? "#3b82f6" : "#2563eb");
    const negAmber = palette[3] ?? (isDark ? "#facc15" : "#d97706");

    const reversed = [...sortedAttributions].reverse();
    const yLabels = reversed.map((a) => a.node);
    const barData = reversed.map((a) => ({
      value: a.contribution,
      itemStyle: {
        color: a.contribution >= 0 ? posBlue : negAmber,
        borderRadius: a.contribution >= 0 ? [0, 3, 3, 0] : [3, 0, 0, 3],
      },
    }));

    const option: echarts.EChartsOption = {
      animation: false,
      grid: { top: 18, right: 56, bottom: 24, left: 120 },
      tooltip: {
        trigger: "axis",
        axisPointer: { type: "shadow" },
        backgroundColor: cardBg,
        borderColor: tooltipBorder,
        textStyle: { color: fgColor, fontSize: 11 },
        formatter: (params: unknown) => {
          const arr = Array.isArray(params) ? params : [];
          const first = arr[0] as { dataIndex?: number } | undefined;
          const idx = typeof first?.dataIndex === "number" ? first.dataIndex : -1;
          const item = reversed[idx];
          if (!item) return "";
          const ciStr =
            item.ci_low !== null &&
            item.ci_low !== undefined &&
            item.ci_high !== null &&
            item.ci_high !== undefined
              ? `[${item.ci_low.toFixed(3)}, ${item.ci_high.toFixed(3)}]`
              : "-";
          const escapeHtml = (raw: string): string =>
            raw
              .replace(/&/g, "&amp;")
              .replace(/</g, "&lt;")
              .replace(/>/g, "&gt;")
              .replace(/"/g, "&quot;")
              .replace(/'/g, "&#39;");
          return [
            `<div style="font-weight:600;margin-bottom:4px">${escapeHtml(item.node)}</div>`,
            `<div>${tx("贡献值", "Contribution")}: <b>${item.contribution >= 0 ? "+" : ""}${item.contribution.toFixed(4)}</b></div>`,
            `<div>${tx("占比", "Share")}: <b>${(item.share * 100).toFixed(1)}%</b></div>`,
            `<div>${tx("置信区间", "95% CI")}: ${ciStr}</div>`,
          ].join("");
        },
      },
      xAxis: {
        type: "value",
        axisLine: { lineStyle: { color: gridBorder } },
        splitLine: { lineStyle: { color: splitBorder, type: "dashed" } },
        axisLabel: { color: mutedColor, fontSize: 10 },
      },
      yAxis: {
        type: "category",
        data: yLabels,
        axisTick: { show: false },
        axisLine: { lineStyle: { color: gridBorder } },
        axisLabel: { color: fgColor, fontSize: 11 },
      },
      series: [
        {
          name: tx("归因贡献", "Attribution"),
          type: "bar",
          barWidth: 16,
          data: barData,
          label: {
            show: true,
            position: "right",
            color: fgColor,
            fontSize: 10,
            formatter: (p: { dataIndex?: number }) => {
              const idx = typeof p.dataIndex === "number" ? p.dataIndex : -1;
              const row = reversed[idx];
              if (!row) return "";
              return `${(row.share * 100).toFixed(1)}%`;
            },
          },
        },
      ],
    };

    chart.setOption(option, true);
    chart.resize();
  }, [activeTab, isDark, open, sortedAttributions, tx]);

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-2xl"
      testId="axsim-causal-rca-drawer"
      closeTestId="axsim-causal-rca-close"
      title={
        <>
          <GitFork className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("根因归因与影响决策", "Causal RCA & Influence")}</span>
        </>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          {activeTab === "rca" ? (
            <Button
              type="button"
              disabled={!canSimRun || rcaRunning}
              onClick={() => void handleRunRca()}
              data-testid="axsim-causal-rca-run"
            >
              <Play className="h-3.5 w-3.5" />
              {rcaRunning
                ? tx("归因中…", "Analyzing…")
                : tx("运行归因", "Run RCA")}
            </Button>
          ) : (
            <Button
              type="button"
              disabled={!canSimRun || influenceRunning}
              onClick={() => void handleRunInfluence()}
              data-testid="axsim-influence-run"
            >
              <Play className="h-3.5 w-3.5" />
              {influenceRunning
                ? tx("计算中…", "Solving…")
                : tx("求解效用", "Solve MEU")}
            </Button>
          )}
        </>
      }
    >
      <div className="space-y-4">
        <Tabs
          value={activeTab}
          onChange={setActiveTab}
          items={[
            {
              key: "rca",
              label: tx("根因归因", "Root Cause"),
              icon: <Activity className="h-3.5 w-3.5" />,
              testId: "axsim-rca-tab",
            },
            {
              key: "influence",
              label: tx("影响决策", "Influence"),
              icon: <GitFork className="h-3.5 w-3.5" />,
              testId: "axsim-influence-tab",
            },
          ]}
        />

        {activeTab === "rca" && (
          <div className="space-y-4">
            {rcaError && (
              <div
                data-testid="axsim-causal-rca-error"
                className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]"
              >
                {rcaError}
              </div>
            )}

            <Card className="p-3.5 space-y-3">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
                <div className="space-y-1">
                  <label className="text-[11px] text-muted-foreground">
                    {tx("归因类型", "Analysis Mode")}
                  </label>
                  <Select
                    value={rcaMode}
                    onChange={(e) => setRcaMode(e.target.value as RcaRunMode)}
                    className="w-full"
                    data-testid="axsim-causal-rca-kind"
                  >
                    {CAUSAL_RCA_KINDS.map((kind) => (
                      <option key={kind} value={kind}>
                        {translateV7SimFlowEnum(kind, locale)}
                      </option>
                    ))}
                  </Select>
                </div>

                <div className="space-y-1">
                  <label className="text-[11px] text-muted-foreground">
                    {tx("目标异常节点", "Target Node")}
                  </label>
                  <Input
                    list="axsim-rca-target-nodes"
                    value={targetNode}
                    onChange={(e) => setTargetNode(e.target.value)}
                    placeholder="C"
                    className="font-mono-tech"
                    data-testid="axsim-causal-rca-target"
                  />
                  <datalist id="axsim-rca-target-nodes">
                    {dagNodeNames.map((n) => (
                      <option key={n} value={n} />
                    ))}
                  </datalist>
                </div>

                <div className="space-y-1">
                  <label className="text-[11px] text-muted-foreground">
                    {tx("随机种子", "Seed")}
                  </label>
                  <NumberInput
                    value={randomSeed}
                    min={0}
                    step={1}
                    onChange={(n) => setRandomSeed(Math.trunc(n))}
                  />
                </div>
              </div>

              {/* DAG Edges prefilled from sandbox */}
              <div className="space-y-2 pt-2 border-t border-border-subtle">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-semibold">
                    {tx("因果拓扑边", "Causal DAG Edges")} ({dagEdges.length})
                  </span>
                  <button
                    type="button"
                    onClick={resetRcaFromSandbox}
                    className="inline-flex items-center gap-1 text-[11px] text-xblue hover:underline cursor-pointer"
                  >
                    <RotateCcw className="h-3 w-3" />
                    {tx("同步沙盘拓扑", "Sync Sandbox")}
                  </button>
                </div>

                <div className="flex flex-wrap gap-1.5 max-h-24 overflow-y-auto">
                  {dagEdges.map((edge, idx) => (
                    <span
                      key={`${edge.src}-${edge.dst}-${idx}`}
                      className="inline-flex items-center gap-1 rounded-md border border-border bg-muted/40 px-2 py-0.5 font-mono-tech text-[11px]"
                    >
                      <span>
                        {edge.src} → {edge.dst}
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          setDagEdges((prev) =>
                            prev.filter((_, i) => i !== idx)
                          )
                        }
                        className="text-muted-foreground hover:text-red-500 cursor-pointer"
                        aria-label={tx("删除边", "Remove edge")}
                      >
                        <Trash2 className="h-2.5 w-2.5" />
                      </button>
                    </span>
                  ))}
                </div>

                <div className="flex items-center gap-2">
                  <Input
                    value={newEdgeSrc}
                    onChange={(e) => setNewEdgeSrc(e.target.value)}
                    placeholder={tx("源节点", "Source")}
                    className="h-7 font-mono-tech"
                  />
                  <span className="text-muted-foreground">→</span>
                  <Input
                    value={newEdgeDst}
                    onChange={(e) => setNewEdgeDst(e.target.value)}
                    placeholder={tx("目标节点", "Target")}
                    className="h-7 font-mono-tech"
                  />
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={handleAddEdge}
                  >
                    <Plus className="h-3 w-3" />
                    {tx("添加", "Add")}
                  </Button>
                </div>
              </div>

              {/* Data Source: Lake table or custom baseline/anomaly snapshot */}
              <div className="space-y-2.5 pt-2 border-t border-border-subtle">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11px] font-semibold">
                    {tx("观测数据来源", "Observation Source")}
                  </span>
                  <SegmentedControl
                    value={dataSource}
                    onChange={setDataSource}
                    items={[
                      { key: "SNAPSHOT", label: tx("自定义快照", "Snapshots") },
                      { key: "LAKE", label: tx("数据湖表", "Lake Table") },
                    ]}
                  />
                </div>

                {dataSource === "LAKE" ? (
                  datasets.length > 0 ? (
                    <Select
                      value={lakeTable}
                      onChange={(e) => setLakeTable(e.target.value)}
                      className="w-full"
                      data-testid="axsim-causal-rca-lake-table"
                    >
                      {datasets.map((ds) => (
                        <option key={ds.id} value={ds.lake_table}>
                          {ds.display_name || ds.name} ({ds.lake_table})
                        </option>
                      ))}
                    </Select>
                  ) : (
                    <Input
                      value={lakeTable}
                      onChange={(e) => setLakeTable(e.target.value)}
                      placeholder="anomaly_metrics"
                      className="font-mono-tech"
                      data-testid="axsim-causal-rca-lake-table"
                    />
                  )
                ) : (
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("基线样本 JSON", "Baseline Rows JSON")}
                      </label>
                      <Textarea
                        rows={4}
                        value={baselineJson}
                        onChange={(e) => setBaselineJson(e.target.value)}
                        className="font-mono-tech text-[11px]"
                        data-testid="axsim-causal-rca-baseline"
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("异常样本 JSON", "Anomaly Rows JSON")}
                      </label>
                      <Textarea
                        rows={4}
                        value={anomalyJson}
                        onChange={(e) => setAnomalyJson(e.target.value)}
                        className="font-mono-tech text-[11px]"
                        data-testid="axsim-causal-rca-anomaly"
                      />
                    </div>
                  </div>
                )}
              </div>
            </Card>

            {/* Waterfall Chart & Attribution Table */}
            <Card className="p-3.5 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold">
                  {tx("上游节点归因瀑布", "Upstream Attribution Waterfall")}
                </span>
                {rcaResult && (
                  <div className="flex items-center gap-2">
                    <Badge variant="xblue">{rcaResult.target_node}</Badge>
                    <span className="font-mono-tech text-[11px] text-muted-foreground">
                      {fmtNum(rcaResult.duration_ms, 0)} ms
                    </span>
                  </div>
                )}
              </div>

              {sortedAttributions.length === 0 ? (
                <div data-testid="axsim-causal-rca-waterfall">
                  <EmptyState
                    title={tx(
                      "暂无归因结果",
                      "Run root-cause analysis to view attributions"
                    )}
                  />
                </div>
              ) : (
                <>
                  <div
                    ref={waterfallRef}
                    data-testid="axsim-causal-rca-waterfall"
                    className="w-full h-[240px]"
                  />

                  <div className="overflow-x-auto rounded-md border border-border-subtle">
                    <table className="w-full text-left text-[11px]">
                      <thead className="bg-muted/40 text-muted-foreground border-b border-border-subtle">
                        <tr>
                          <th className="px-2.5 py-1.5 font-medium">
                            {tx("上游节点", "Node")}
                          </th>
                          <th className="px-2.5 py-1.5 font-medium text-right">
                            {tx("归因贡献", "Contribution")}
                          </th>
                          <th className="px-2.5 py-1.5 font-medium text-right">
                            {tx("置信区间", "95% CI")}
                          </th>
                          <th className="px-2.5 py-1.5 font-medium text-right">
                            {tx("归因占比", "Share")}
                          </th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-border-subtle">
                        {sortedAttributions.map((item) => (
                          <tr key={item.node}>
                            <td className="px-2.5 py-1.5 font-mono-tech font-medium">
                              {item.node}
                            </td>
                            <td
                              className={`px-2.5 py-1.5 text-right font-mono-tech font-semibold tabular-nums ${
                                item.contribution >= 0
                                  ? "text-xblue"
                                  : "text-amber-600 dark:text-amber-400"
                              }`}
                            >
                              {item.contribution >= 0 ? "+" : ""}
                              {fmtNum(item.contribution, 4)}
                            </td>
                            <td className="px-2.5 py-1.5 text-right font-mono-tech text-muted-foreground tabular-nums">
                              {item.ci_low !== null &&
                              item.ci_low !== undefined &&
                              item.ci_high !== null &&
                              item.ci_high !== undefined
                                ? `[${fmtNum(item.ci_low, 3)}, ${fmtNum(item.ci_high, 3)}]`
                                : "-"}
                            </td>
                            <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums">
                              {fmtNum(item.share * 100, 1)}%
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </>
              )}
            </Card>
          </div>
        )}

        {activeTab === "influence" && (
          <div className="space-y-4">
            {influenceError && (
              <div
                data-testid="axsim-influence-error"
                className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]"
              >
                {influenceError}
              </div>
            )}

            <Card className="p-3.5 space-y-3">
              <div className="flex items-center justify-between">
                <label className="text-xs font-semibold">
                  {tx("影响图规格 (JSON)", "Influence Diagram Spec (JSON)")}
                </label>
                <button
                  type="button"
                  onClick={() => {
                    setDiagramSpecJson(
                      JSON.stringify(DEFAULT_INFLUENCE_SPEC, null, 2)
                    );
                    setEvidenceJson("{}");
                  }}
                  className="inline-flex items-center gap-1 text-[11px] text-xblue hover:underline cursor-pointer"
                >
                  <RotateCcw className="h-3 w-3" />
                  {tx("恢复示例", "Reset Sample")}
                </button>
              </div>
              <Textarea
                rows={10}
                value={diagramSpecJson}
                onChange={(e) => setDiagramSpecJson(e.target.value)}
                className="font-mono-tech text-[11px]"
                data-testid="axsim-influence-spec-input"
              />

              <div className="space-y-1">
                <label className="text-[11px] font-medium text-muted-foreground">
                  {tx("已观测证据状态 (JSON)", "Observed Evidence (JSON)")}
                </label>
                <Input
                  value={evidenceJson}
                  onChange={(e) => setEvidenceJson(e.target.value)}
                  placeholder='{"demand_surge": "surge"}'
                  className="font-mono-tech"
                  data-testid="axsim-influence-evidence-input"
                />
              </div>
            </Card>

            {influenceResult && (
              <Card
                className="p-3.5 space-y-3"
                data-testid="axsim-influence-result"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-2.5">
                  <div>
                    <div className="text-[11px] text-muted-foreground">
                      {tx("最大期望效用", "Max Expected Utility")}
                    </div>
                    <div
                      className="text-lg font-semibold font-mono-tech tabular-nums text-xblue"
                      data-testid="axsim-influence-meu-value"
                    >
                      {fmtNum(influenceResult.max_expected_utility, 4)}
                    </div>
                  </div>
                  <span className="font-mono-tech text-[11px] text-muted-foreground">
                    {fmtNum(influenceResult.duration_ms, 0)} ms
                  </span>
                </div>

                <div className="space-y-2.5">
                  {influenceResult.policies.map((policy) => {
                    const entries = Object.entries(policy.state_utilities ?? {});
                    const maxAbs = Math.max(
                      1,
                      ...entries.map(([, val]) => Math.abs(val))
                    );
                    return (
                      <div
                        key={policy.decision_node}
                        className="rounded-md border border-border-subtle bg-muted/20 p-3 space-y-2"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span className="font-mono-tech font-semibold text-xs">
                              {policy.decision_node}
                            </span>
                            <Badge variant="xblue">
                              {tx("推荐动作", "Recommended")}:{" "}
                              {policy.recommended_state}
                            </Badge>
                          </div>
                          <span className="font-mono-tech text-xs font-semibold tabular-nums">
                            EU {fmtNum(policy.expected_utility, 3)}
                          </span>
                        </div>

                        <div className="space-y-1.5">
                          {entries.map(([state, util]) => {
                            const isBest = state === policy.recommended_state;
                            const pct = Math.min(
                              100,
                              Math.max(4, (Math.abs(util) / maxAbs) * 100)
                            );
                            return (
                              <div
                                key={state}
                                className="flex items-center gap-2 text-[11px]"
                              >
                                <span
                                  className={`w-24 truncate font-mono-tech ${
                                    isBest
                                      ? "font-semibold text-xblue"
                                      : "text-muted-foreground"
                                  }`}
                                >
                                  {state}
                                </span>
                                <div className="flex-1 h-3 rounded bg-muted/60 overflow-hidden">
                                  <div
                                    className={
                                      isBest
                                        ? "h-full bg-xblue"
                                        : util >= 0
                                          ? "h-full bg-zinc-400 dark:bg-zinc-600"
                                          : "h-full bg-amber-500/75"
                                    }
                                    style={{ width: `${pct}%` }}
                                  />
                                </div>
                                <span className="w-16 text-right font-mono-tech tabular-nums">
                                  {fmtNum(util, 2)}
                                </span>
                              </div>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </Card>
            )}
          </div>
        )}
      </div>
    </Drawer>
  );
}
