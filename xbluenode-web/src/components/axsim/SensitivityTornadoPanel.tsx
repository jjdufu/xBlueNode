import { useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import { BarChart3, Play, Scale } from "lucide-react";
import {
  axsimApi,
  type AxSimAction,
  type EdgeSensitivityRank,
  type SandboxGraphNode,
  type SensitivityAnalysisResponse,
} from "@/lib/api/axsim";
import type { MonteCarloSamplerKind } from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  NumberInput,
  Select,
  Switch,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import {
  MONTE_CARLO_SAMPLER_KINDS,
  translateV7SimFlowEnum,
} from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";
import { getChartPalette, getChartSurfaceTokens } from "@/lib/chartTheme";
import { useTheme } from "@/lib/theme";

export interface SensitivityTornadoPanelProps {
  readonly sandboxId: string;
  readonly nodes: SandboxGraphNode[];
  readonly actions?: AxSimAction[];
}

export function SensitivityTornadoPanel({
  sandboxId,
  nodes,
  actions = [],
}: SensitivityTornadoPanelProps) {
  const { tx, locale, fmtNum } = useI18n();
  const { isDark } = useTheme();
  const { can } = usePrincipal();
  const canSimRun = can("SIM_RUN");

  const [targetNodeId, setTargetNodeId] = useState<string>("");
  const [targetMetric, setTargetMetric] = useState<string>("output");
  const [samples, setSamples] = useState<number>(128);
  const [coefficientCv, setCoefficientCv] = useState<number>(0.2);
  const [seed, setSeed] = useState<number>(42);
  const [primarySampler, setPrimarySampler] =
    useState<MonteCarloSamplerKind>("SOBOL_QMC");
  const [compareSamplers, setCompareSamplers] = useState<boolean>(true);

  const [running, setRunning] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [qmcResult, setQmcResult] =
    useState<SensitivityAnalysisResponse | null>(null);
  const [pseudoResult, setPseudoResult] =
    useState<SensitivityAnalysisResponse | null>(null);

  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const chartRef = useRef<echarts.ECharts | null>(null);

  useEffect(() => {
    if (nodes.length === 0) return;
    const matched = nodes.find((n) => n.id === targetNodeId);
    const chosen = matched ?? nodes[0];
    if (!matched) {
      setTargetNodeId(chosen.id);
    }
    const keys = Object.keys(chosen.metrics ?? {});
    if (keys.length > 0 && !keys.includes(targetMetric)) {
      setTargetMetric(keys[0]);
    }
  }, [nodes, targetMetric, targetNodeId]);

  const activeNodeMetrics = useMemo(() => {
    const found = nodes.find((n) => n.id === targetNodeId);
    return found ? Object.keys(found.metrics ?? {}) : [];
  }, [nodes, targetNodeId]);

  const primaryResult = useMemo(() => {
    if (primarySampler === "SOBOL_QMC") return qmcResult ?? pseudoResult;
    return pseudoResult ?? qmcResult;
  }, [primarySampler, pseudoResult, qmcResult]);

  const topRankings: readonly EdgeSensitivityRank[] = useMemo(() => {
    if (!primaryResult?.rankings) return [];
    return [...primaryResult.rankings]
      .sort((a, b) => b.sobol_st - a.sobol_st)
      .slice(0, 10);
  }, [primaryResult]);

  const handleRun = async () => {
    if (!canSimRun || !sandboxId || !targetNodeId || !targetMetric.trim()) {
      return;
    }
    setRunning(true);
    setErrorMsg(null);
    const buildReq = (sampler: MonteCarloSamplerKind) => ({
      target_node_id: targetNodeId,
      target_metric: targetMetric.trim(),
      actions: actions.length > 0 ? actions : undefined,
      top_k: 10,
      params: {
        mode: "STEADY" as const,
        uncertainty: {
          samples: Math.max(16, Math.min(500, Math.trunc(samples))),
          coefficient_cv: Math.max(0.01, Math.min(1, coefficientCv)),
          seed: Math.max(0, Math.trunc(seed)),
          sampler_kind: sampler,
        },
      },
    });

    try {
      if (compareSamplers) {
        const [qmc, pseudo] = await Promise.all([
          axsimApi.runSensitivity(sandboxId, buildReq("SOBOL_QMC")),
          axsimApi.runSensitivity(sandboxId, buildReq("PSEUDO_RANDOM")),
        ]);
        setQmcResult(qmc);
        setPseudoResult(pseudo);
      } else {
        const single = await axsimApi.runSensitivity(
          sandboxId,
          buildReq(primarySampler)
        );
        if (primarySampler === "SOBOL_QMC") {
          setQmcResult(single);
          setPseudoResult(null);
        } else {
          setPseudoResult(single);
          setQmcResult(null);
        }
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  // ECharts lifecycle with safe dispose
  useEffect(() => {
    const el = chartContainerRef.current;
    if (!el) return;
    const chart = echarts.init(el, undefined, {
      width: el.clientWidth > 0 ? el.clientWidth : 480,
      height: el.clientHeight > 0 ? el.clientHeight : 320,
    });
    chartRef.current = chart;

    const ro = new ResizeObserver(() => {
      if (!chart.isDisposed() && el.clientWidth > 0 && el.clientHeight > 0) {
        chart.resize({ width: el.clientWidth, height: el.clientHeight });
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      chartRef.current = null;
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore ZRender unmount error on zero-size containers
      }
    };
  }, [topRankings.length]);

  useEffect(() => {
    const chart = chartRef.current;
    if (!chart || chart.isDisposed()) return;
    if (topRankings.length === 0) {
      chart.clear();
      return;
    }

    const surface = getChartSurfaceTokens(isDark);
    const palette = getChartPalette(isDark);
    const fgColor = surface.text;
    const mutedColor = surface.subtext;
    const gridBorder = surface.axisLine;
    const splitBorder = surface.splitLine;
    const cardBg = surface.tooltipBg;
    const tooltipBorder = surface.tooltipBorder;
    const bluePrimary = palette[0] ?? (isDark ? "#3b82f6" : "#2563eb");
    const slateFirst = isDark ? "#94a3b8" : "#475569";

    const ordered = [...topRankings].reverse();
    const labels = ordered.map(
      (r) => `${r.src_type} → ${r.dst_type} (${r.edge_type})`
    );
    const s1Series = ordered.map((r) => -Math.max(0, r.sobol_s1));
    const stSeries = ordered.map((r) => Math.max(0, r.sobol_st));
    const maxVal = Math.max(
      0.1,
      ...ordered.map((r) => Math.max(Math.abs(r.sobol_s1), Math.abs(r.sobol_st)))
    );
    const axisBound = Number((Math.min(1.05, maxVal * 1.15)).toFixed(2));

    const s1Name = tx("一阶敏感性 (S1)", "First-Order (S1)");
    const stName = tx("总阶敏感性 (ST)", "Total-Order (ST)");

    const option: echarts.EChartsOption = {
      animation: false,
      legend: {
        top: 2,
        right: 12,
        textStyle: { color: mutedColor, fontSize: 11 },
      },
      grid: {
        top: 32,
        left: 190,
        right: 28,
        bottom: 28,
      },
      tooltip: {
        trigger: "axis",
        axisPointer: { type: "shadow" },
        backgroundColor: cardBg,
        borderColor: tooltipBorder,
        textStyle: { color: fgColor, fontSize: 11 },
        formatter: (params: unknown) => {
          const list = Array.isArray(params) ? params : [];
          if (list.length === 0) return "";
          const escapeHtml = (raw: string): string =>
            raw
              .replace(/&/g, "&amp;")
              .replace(/</g, "&lt;")
              .replace(/>/g, "&gt;")
              .replace(/"/g, "&quot;")
              .replace(/'/g, "&#39;");
          const firstItem = list[0] as { name?: string };
          const lines = [
            `<div style="font-weight:600;margin-bottom:4px">${escapeHtml(firstItem.name ?? "")}</div>`,
          ];
          for (const item of list) {
            const rec = item as {
              seriesName?: string;
              value?: number;
              marker?: string;
            };
            const mag = typeof rec.value === "number" ? Math.abs(rec.value) : 0;
            lines.push(
              `<div>${rec.marker ?? ""}${escapeHtml(rec.seriesName ?? "")}: <b>${mag.toFixed(4)}</b></div>`
            );
          }
          return lines.join("");
        },
      },
      xAxis: {
        type: "value",
        min: -axisBound,
        max: axisBound,
        axisLine: { lineStyle: { color: gridBorder } },
        splitLine: { lineStyle: { color: splitBorder, type: "dashed" } },
        axisLabel: {
          color: mutedColor,
          fontSize: 10,
          formatter: (val: number) => Math.abs(val).toFixed(2),
        },
      },
      yAxis: {
        type: "category",
        data: labels,
        axisTick: { show: false },
        axisLine: { lineStyle: { color: gridBorder } },
        axisLabel: {
          color: fgColor,
          fontSize: 11,
          width: 175,
          overflow: "truncate",
        },
      },
      series: [
        {
          name: s1Name,
          type: "bar",
          stack: "sobol",
          barWidth: 14,
          data: s1Series,
          itemStyle: {
            color: slateFirst,
            borderRadius: [3, 0, 0, 3],
          },
          label: {
            show: true,
            position: "left",
            color: mutedColor,
            fontSize: 10,
            formatter: (p: { value?: unknown }) => {
              const v = typeof p.value === "number" ? Math.abs(p.value) : 0;
              return v > 0.005 ? v.toFixed(2) : "";
            },
          },
        },
        {
          name: stName,
          type: "bar",
          stack: "sobol",
          barWidth: 14,
          data: stSeries,
          itemStyle: {
            color: bluePrimary,
            borderRadius: [0, 3, 3, 0],
          },
          label: {
            show: true,
            position: "right",
            color: fgColor,
            fontSize: 10,
            formatter: (p: { value?: unknown }) => {
              const v = typeof p.value === "number" ? Math.abs(p.value) : 0;
              return v > 0.005 ? v.toFixed(2) : "";
            },
          },
        },
      ],
    };

    chart.setOption(option, true);
    chart.resize();
  }, [isDark, topRankings, tx]);

  // Compute unified band domain for QMC vs Pseudo-Random P10/P50/P90 comparison
  const bandComparison = useMemo(() => {
    const items: SensitivityAnalysisResponse[] = [];
    if (qmcResult) items.push(qmcResult);
    if (pseudoResult) items.push(pseudoResult);
    if (items.length === 0) return null;
    const minBand = Math.min(...items.map((r) => r.p10));
    const maxBand = Math.max(...items.map((r) => r.p90));
    const span = maxBand - minBand > 1e-9 ? maxBand - minBand : 1;
    return { items, minBand, maxBand, span };
  }, [pseudoResult, qmcResult]);

  return (
    <div className="space-y-4" data-testid="axsim-sensitivity-panel">
      {/* Configuration Card */}
      <Card className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-2.5">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <BarChart3 className="h-4 w-4 text-xblue" />
            <span>{tx("敏感性龙卷风分析", "Sobol Sensitivity Analysis")}</span>
          </div>
          <Button
            type="button"
            disabled={!canSimRun || running || !targetNodeId}
            onClick={() => void handleRun()}
            data-testid="axsim-sensitivity-run"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("计算中…", "Running…") : tx("运行分析", "Run")}
          </Button>
        </div>

        {errorMsg && (
          <div className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]">
            {errorMsg}
          </div>
        )}

        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-6 gap-3 text-xs items-end">
          <div className="lg:col-span-2 space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("目标节点", "Target Node")}
            </label>
            <Select
              value={targetNodeId}
              onChange={(e) => setTargetNodeId(e.target.value)}
              className="w-full"
              data-testid="axsim-sensitivity-node-select"
            >
              {nodes.map((n) => (
                <option key={n.id} value={n.id}>
                  [{n.type_name}] {n.title}
                </option>
              ))}
            </Select>
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("目标指标", "Target Metric")}
            </label>
            <Input
              list="axsim-sensitivity-metrics"
              value={targetMetric}
              onChange={(e) => setTargetMetric(e.target.value)}
              placeholder="output"
              className="font-mono-tech"
              data-testid="axsim-sensitivity-metric-input"
            />
            <datalist id="axsim-sensitivity-metrics">
              {activeNodeMetrics.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("抽样数", "Samples")}
            </label>
            <NumberInput
              value={samples}
              min={16}
              max={500}
              step={16}
              onChange={(n) => setSamples(Math.trunc(n))}
              data-testid="axsim-sensitivity-samples-input"
            />
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("变异系数", "Coeff. CV")}
            </label>
            <NumberInput
              value={coefficientCv}
              min={0.01}
              max={1}
              step={0.05}
              onChange={setCoefficientCv}
              data-testid="axsim-sensitivity-cv-input"
            />
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-muted-foreground">
              {tx("主采样策略", "Primary Sampler")}
            </label>
            <Select
              value={primarySampler}
              onChange={(e) =>
                setPrimarySampler(e.target.value as MonteCarloSamplerKind)
              }
              className="w-full"
              data-testid="axsim-sensitivity-sampler-select"
            >
              {MONTE_CARLO_SAMPLER_KINDS.map((kind) => (
                <option key={kind} value={kind}>
                  {translateV7SimFlowEnum(kind, locale)}
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-1 text-xs">
          <div className="flex items-center gap-2">
            <Switch
              checked={compareSamplers}
              onCheckedChange={setCompareSamplers}
              data-testid="axsim-sensitivity-compare-switch"
              aria-label={tx("对比双采样收敛带", "Compare QMC vs Pseudo-Random")}
            />
            <span className="text-muted-foreground">
              {tx(
                "同步对比准蒙特卡洛与伪随机收敛带",
                "Compare Sobol QMC vs Pseudo-Random convergence bands"
              )}
            </span>
          </div>
          <div className="flex items-center gap-2">
            <span className="text-[11px] text-muted-foreground">
              {tx("随机种子", "Seed")}
            </span>
            <NumberInput
              value={seed}
              min={0}
              step={1}
              onChange={(n) => setSeed(Math.trunc(n))}
              className="w-24"
            />
          </div>
        </div>
      </Card>

      {/* Convergence Bands Comparison */}
      <Card className="p-4 space-y-3" data-testid="axsim-sensitivity-qmc-bands">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-semibold">
            <Scale className="h-3.5 w-3.5 text-xblue" />
            <span>
              {tx(
                "收敛分位带对照 (P10 / P50 / P90)",
                "Convergence Quantile Bands (P10 / P50 / P90)"
              )}
            </span>
          </div>
          {qmcResult && pseudoResult && (
            <Badge variant="xblue">
              {tx("双策略对比", "Dual Sampler Compare")}
            </Badge>
          )}
        </div>

        {!bandComparison ? (
          <div className="text-xs text-muted-foreground py-3">
            {tx(
              "运行后展示准蒙特卡洛与伪随机分位收敛区间",
              "Run analysis to compare P10 / P50 / P90 convergence bands"
            )}
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
            {bandComparison.items.map((item) => {
              const leftPct = Math.max(
                0,
                Math.min(
                  100,
                  ((item.p10 - bandComparison.minBand) / bandComparison.span) *
                    100
                )
              );
              const rightPct = Math.max(
                leftPct + 2,
                Math.min(
                  100,
                  ((item.p90 - bandComparison.minBand) / bandComparison.span) *
                    100
                )
              );
              const medPct = Math.max(
                leftPct,
                Math.min(
                  rightPct,
                  ((item.p50 - bandComparison.minBand) / bandComparison.span) *
                    100
                )
              );
              const spread = item.p90 - item.p10;
              const isQmc = item.sampler_kind === "SOBOL_QMC";

              return (
                <div
                  key={item.sampler_kind}
                  data-testid={`axsim-sensitivity-band-${item.sampler_kind}`}
                  className="rounded-lg border border-border-subtle bg-muted/20 p-3 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <Badge variant={isQmc ? "xblue" : "neutral"}>
                      {translateV7SimFlowEnum(item.sampler_kind, locale)}
                    </Badge>
                    <span className="font-mono-tech text-[11px] text-muted-foreground tabular-nums">
                      {tx("带宽", "Spread")}: {fmtNum(spread, 3)}
                    </span>
                  </div>

                  {/* Visual Band Track */}
                  <div className="relative h-5 rounded bg-muted/60 border border-border-subtle overflow-hidden">
                    <div
                      className={
                        isQmc
                          ? "absolute top-0 bottom-0 bg-xblue/25 border-x-2 border-xblue"
                          : "absolute top-0 bottom-0 bg-zinc-500/25 border-x-2 border-zinc-500"
                      }
                      style={{
                        left: `${leftPct}%`,
                        width: `${Math.max(2, rightPct - leftPct)}%`,
                      }}
                    />
                    <div
                      className={
                        isQmc
                          ? "absolute top-0 bottom-0 w-0.5 bg-xblue"
                          : "absolute top-0 bottom-0 w-0.5 bg-foreground"
                      }
                      style={{ left: `${medPct}%` }}
                    />
                  </div>

                  <div className="grid grid-cols-4 gap-2 text-[11px] font-mono-tech tabular-nums">
                    <div>
                      <div className="text-[10px] text-muted-foreground">
                        {tx("均值", "Mean")}
                      </div>
                      <div className="font-semibold">
                        {fmtNum(item.mean_value, 3)}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-muted-foreground">
                        P10
                      </div>
                      <div>{fmtNum(item.p10, 3)}</div>
                    </div>
                    <div>
                      <div className="text-[10px] text-muted-foreground">
                        P50
                      </div>
                      <div className="font-semibold text-xblue">
                        {fmtNum(item.p50, 3)}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-muted-foreground">
                        P90
                      </div>
                      <div>{fmtNum(item.p90, 3)}</div>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </Card>

      {/* Tornado Chart & Top-10 Table */}
      <Card className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs font-semibold">
            {tx(
              "因果边敏感性 Top-10 龙卷风图",
              "Top-10 Causal Edge Sensitivity Tornado"
            )}
          </div>
          {primaryResult && (
            <Badge variant="outline">
              {translateV7SimFlowEnum(primaryResult.sampler_kind, locale)} ·{" "}
              {primaryResult.target_metric}
            </Badge>
          )}
        </div>

        {topRankings.length === 0 ? (
          <div data-testid="axsim-sensitivity-tornado-chart">
            <EmptyState
              title={tx(
                "暂无敏感性排序数据",
                "No sensitivity rankings available"
              )}
            />
          </div>
        ) : (
          <>
            <div
              ref={chartContainerRef}
              data-testid="axsim-sensitivity-tornado-chart"
              className="w-full h-[320px]"
            />

            <div className="overflow-x-auto rounded-md border border-border-subtle">
              <table className="w-full text-left text-[11px]">
                <thead className="bg-muted/40 text-muted-foreground border-b border-border-subtle">
                  <tr>
                    <th className="px-2.5 py-1.5 font-medium">#</th>
                    <th className="px-2.5 py-1.5 font-medium">
                      {tx("因果边", "Causal Edge")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium">
                      {tx("关系类型", "Edge Type")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("一阶 S1", "First-Order S1")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("总阶 ST", "Total-Order ST")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("交互项", "Interaction")}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border-subtle">
                  {topRankings.map((row, idx) => (
                    <tr
                      key={`${row.src_type}-${row.dst_type}-${row.edge_type}-${idx}`}
                    >
                      <td className="px-2.5 py-1.5 font-mono-tech text-muted-foreground">
                        {idx + 1}
                      </td>
                      <td className="px-2.5 py-1.5 font-medium">
                        {row.src_type} → {row.dst_type}
                      </td>
                      <td className="px-2.5 py-1.5 font-mono-tech">
                        {row.edge_type}
                      </td>
                      <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums">
                        {fmtNum(row.sobol_s1, 4)}
                      </td>
                      <td className="px-2.5 py-1.5 text-right font-mono-tech font-semibold tabular-nums text-xblue">
                        {fmtNum(row.sobol_st, 4)}
                      </td>
                      <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums text-muted-foreground">
                        {fmtNum(Math.max(0, row.sobol_st - row.sobol_s1), 4)}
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
  );
}
