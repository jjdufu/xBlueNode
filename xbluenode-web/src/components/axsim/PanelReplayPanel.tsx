import { useCallback, useEffect, useMemo, useState } from "react";
import { Activity, Play, RefreshCw, Trash2 } from "lucide-react";
import { useI18n } from "@/i18n";
import {
  axsimApi,
  type ReplayStepPoint,
  type SimReplayRecord,
  type SimReplaySeriesResponse,
} from "@/lib/api/axsim";
import type { ReplayOriginMode } from "@/lib/api/enums";
import type { WidgetDataResponse, WidgetRecord } from "@/lib/api/xblueview";
import { usePrincipal } from "@/lib/permissions";
import { useTheme } from "@/lib/theme";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  NumberInput,
  SegmentedControl,
  StatCard,
  StatusBadge,
} from "@/components/ui/primitives";
import { extractReplaySummaryMetrics } from "@/components/xblueview/logic";
import { EChartsWidget } from "@/components/xblueview/widgets/EChartsWidget";

function buildReplayWidgetData(
  points: readonly ReplayStepPoint[]
): WidgetDataResponse | null {
  if (points.length === 0) return null;
  const benchKeys = Array.from(
    new Set(
      points.flatMap((pt) => Object.keys(pt.benchmark_multiples ?? {}))
    )
  ).slice(0, 3);

  const columns = [
    { name: "step_key", data_type: "STRING" },
    { name: "nav_multiple", data_type: "FLOAT64" },
    ...benchKeys.map((bk) => ({ name: `bench_${bk}`, data_type: "FLOAT64" })),
    { name: "drawdown", data_type: "FLOAT64" },
    { name: "is_halted", data_type: "BOOLEAN" },
  ];

  const rows: unknown[][] = points.map((pt) => [
    pt.step_key,
    pt.nav_multiple,
    ...benchKeys.map((bk) => pt.benchmark_multiples?.[bk] ?? null),
    pt.drawdown,
    pt.is_halted,
  ]);

  return {
    columns,
    rows,
    row_count: rows.length,
    truncated: false,
    generated_at: new Date().toISOString(),
    data_version: "replay-series",
    drill_level: 0,
  };
}

export function PanelReplayPanel() {
  const { tx, tEnum, fmtNum, fmtTime } = useI18n();
  const { isDark } = useTheme();
  const { can } = usePrincipal();
  const canSimRun = can("SIM_RUN");

  const [replays, setReplays] = useState<SimReplayRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string>("");
  const [seriesRes, setSeriesRes] = useState<SimReplaySeriesResponse | null>(
    null
  );
  const [loadingList, setLoadingList] = useState(false);
  const [loadingSeries, setLoadingSeries] = useState(false);
  const [running, setRunning] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // Create form state
  const [replayName, setReplayName] = useState("");
  const [panelDataset, setPanelDataset] = useState("");
  const [benchmarkDataset, setBenchmarkDataset] = useState("");
  const [originMode, setOriginMode] =
    useState<ReplayOriginMode>("SINGLE_ORIGIN");
  const [slotCount, setSlotCount] = useState(12);
  const [rebalanceInterval, setRebalanceInterval] = useState(5);
  const [tenureSteps, setTenureSteps] = useState(60);

  const loadReplays = useCallback(async () => {
    setLoadingList(true);
    setErrorMsg(null);
    try {
      const res = await axsimApi.listPanelReplays({ limit: 50 });
      const items = Array.isArray(res?.items) ? res.items : [];
      setReplays(items);
      setSelectedId((prev) => {
        if (prev && items.some((r) => r.id === prev)) return prev;
        return items[0]?.id ?? "";
      });
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingList(false);
    }
  }, []);

  useEffect(() => {
    void loadReplays();
  }, [loadReplays]);

  useEffect(() => {
    if (!selectedId) {
      setSeriesRes(null);
      return;
    }
    let cancelled = false;
    setLoadingSeries(true);
    void axsimApi
      .getPanelReplaySeries(selectedId)
      .then((res) => {
        if (!cancelled) {
          setSeriesRes(res);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setSeriesRes(null);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingSeries(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId]);

  const selectedReplay = useMemo(
    () => replays.find((r) => r.id === selectedId) ?? null,
    [replays, selectedId]
  );

  const metrics = useMemo(
    () =>
      selectedReplay ? extractReplaySummaryMetrics(selectedReplay) : null,
    [selectedReplay]
  );

  const chartData = useMemo(
    () => buildReplayWidgetData(seriesRes?.series ?? []),
    [seriesRes]
  );

  const chartWidget = useMemo<WidgetRecord>(
    () => ({
      id: selectedReplay
        ? `replay-chart-${selectedReplay.id}`
        : "replay-chart-empty",
      tenant_id: "default",
      dashboard_id: "panel-replay",
      widget_kind: "TRAJECTORY_DRAWDOWN",
      title: selectedReplay?.name ?? tx("轨迹回撤", "Trajectory"),
      position: { x: 0, y: 0, w: 12, h: 8 },
      data_source: { kind: "STATIC", columns: [], rows: [] },
      encoding: {
        x: "step_key",
        y: ["nav_multiple"],
        drawdown: "drawdown",
      },
      options: {
        halt_field: "is_halted",
        decimals: 3,
      },
      drill: [],
      refresh_mode: "MANUAL",
      refresh_seconds: 60,
      deps: {
        dataset_ids: [],
        type_names: [],
        metrics: [],
        alerts: false,
        scenario_ids: [],
      },
      created_at: "",
      updated_at: "",
    }),
    [selectedReplay, tx]
  );

  const handleRunReplay = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canSimRun) return;
    const trimmedName = replayName.trim() || tx("面板回放", "Panel Replay");
    const trimmedDs = panelDataset.trim();
    if (!trimmedDs) {
      setErrorMsg(tx("请填写面板数据集", "Panel dataset is required"));
      return;
    }
    setRunning(true);
    setErrorMsg(null);
    try {
      const created = await axsimApi.createPanelReplay({
        name: trimmedName,
        subgraph_slug: "main",
        spec: {
          panel_dataset: trimmedDs,
          ...(benchmarkDataset.trim()
            ? { benchmark_dataset: benchmarkDataset.trim() }
            : {}),
          origin_mode: originMode,
          slot_count: slotCount,
          rebalance_interval_steps: rebalanceInterval,
          tenure_steps: tenureSteps,
        },
      });
      setReplays((prev) => [
        created,
        ...prev.filter((r) => r.id !== created.id),
      ]);
      setSelectedId(created.id);
      setReplayName("");
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  const handleDeleteReplay = async (id: string) => {
    if (!canSimRun) return;
    setErrorMsg(null);
    try {
      await axsimApi.deletePanelReplay(id);
      setReplays((prev) => {
        const next = prev.filter((r) => r.id !== id);
        if (selectedId === id) {
          setSelectedId(next[0]?.id ?? "");
        }
        return next;
      });
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const fmtPct = (v: number | null | undefined): string => {
    if (v === null || v === undefined || !Number.isFinite(v)) return "-";
    return `${fmtNum(v * 100, 2)}%`;
  };

  const fmtMult = (v: number | null | undefined): string => {
    if (v === null || v === undefined || !Number.isFinite(v)) return "-";
    return `${fmtNum(v, 3)}×`;
  };

  return (
    <div
      className="grid grid-cols-1 lg:grid-cols-12 gap-4"
      data-testid="panel-replay-panel"
    >
      {/* Left Column: Run Form + Saved Replays */}
      <div className="lg:col-span-4 space-y-4">
        {canSimRun && (
          <Card className="p-4 space-y-3">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold flex items-center gap-1.5">
                <Activity className="h-3.5 w-3.5 text-xblue" />
                {tx("新建回放", "New Replay")}
              </span>
            </div>

            <form
              onSubmit={(e) => void handleRunReplay(e)}
              className="space-y-2.5 text-xs"
            >
              <div className="space-y-1">
                <label className="block text-muted-foreground">
                  {tx("回放名称", "Name")}
                </label>
                <Input
                  data-testid="replay-name-input"
                  value={replayName}
                  onChange={(e) => setReplayName(e.target.value)}
                  placeholder="panel-run-01"
                />
              </div>

              <div className="space-y-1">
                <label className="block text-muted-foreground">
                  {tx("面板数据集", "Panel Dataset")}
                </label>
                <Input
                  data-testid="replay-dataset-input"
                  value={panelDataset}
                  onChange={(e) => setPanelDataset(e.target.value)}
                  placeholder="scored_panel"
                  className="font-mono-tech"
                />
              </div>

              <div className="space-y-1">
                <label className="block text-muted-foreground">
                  {tx("基准数据集", "Benchmark")}
                </label>
                <Input
                  data-testid="replay-benchmark-input"
                  value={benchmarkDataset}
                  onChange={(e) => setBenchmarkDataset(e.target.value)}
                  placeholder="benchmark_series"
                  className="font-mono-tech"
                />
              </div>

              <div className="space-y-1">
                <label className="block text-muted-foreground">
                  {tx("起跑模式", "Origin Mode")}
                </label>
                <SegmentedControl<ReplayOriginMode>
                  value={originMode}
                  onChange={setOriginMode}
                  className="w-full"
                  items={[
                    {
                      key: "SINGLE_ORIGIN",
                      label: tEnum("SINGLE_ORIGIN"),
                      testId: "replay-origin-single",
                    },
                    {
                      key: "ALL_ORIGINS",
                      label: tEnum("ALL_ORIGINS"),
                      testId: "replay-origin-all",
                    },
                  ]}
                />
              </div>

              <div className="grid grid-cols-3 gap-2">
                <div className="space-y-1">
                  <label className="block text-muted-foreground">
                    {tx("槽位数", "Slots")}
                  </label>
                  <NumberInput
                    data-testid="replay-slots-input"
                    min={1}
                    max={256}
                    value={slotCount}
                    onChange={setSlotCount}
                  />
                </div>
                <div className="space-y-1">
                  <label className="block text-muted-foreground">
                    {tx("轮换步长", "Interval")}
                  </label>
                  <NumberInput
                    data-testid="replay-interval-input"
                    min={1}
                    max={250}
                    value={rebalanceInterval}
                    onChange={setRebalanceInterval}
                  />
                </div>
                <div className="space-y-1">
                  <label className="block text-muted-foreground">
                    {tx("持有步数", "Tenure")}
                  </label>
                  <NumberInput
                    data-testid="replay-tenure-input"
                    min={1}
                    max={1000}
                    value={tenureSteps}
                    onChange={setTenureSteps}
                  />
                </div>
              </div>

              <Button
                type="submit"
                disabled={running}
                data-testid="run-panel-replay-btn"
                className="w-full"
              >
                <Play className="h-3.5 w-3.5" />
                {running ? tx("回放中…", "Running…") : tx("回放", "Replay")}
              </Button>
            </form>
          </Card>
        )}

        <Card className="p-4 space-y-2.5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-semibold">
              {tx("历史回放", "Saved Replays")} ({fmtNum(replays.length, 0)})
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={loadingList}
              onClick={() => void loadReplays()}
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${loadingList ? "animate-spin" : ""}`}
              />
              {tx("刷新", "Refresh")}
            </Button>
          </div>

          {replays.length === 0 ? (
            <div className="py-4 text-center text-xs text-muted-foreground">
              {loadingList
                ? tx("加载中…", "Loading…")
                : tx("暂无回放记录", "No saved replays")}
            </div>
          ) : (
            <div className="space-y-1.5 max-h-80 overflow-y-auto">
              {replays.map((rep) => {
                const active = rep.id === selectedId;
                return (
                  <div
                    key={rep.id}
                    data-testid={`replay-item-${rep.id}`}
                    onClick={() => setSelectedId(rep.id)}
                    className={`flex items-center justify-between gap-2 rounded-md border px-2.5 py-2 text-xs cursor-pointer transition-colors ${
                      active
                        ? "border-xblue bg-xblue-soft/45"
                        : "border-border bg-card hover:bg-hover-bg"
                    }`}
                  >
                    <div className="min-w-0 space-y-0.5">
                      <div className="font-medium truncate">{rep.name}</div>
                      <div className="flex items-center gap-1.5 text-[10px] text-muted-foreground font-mono-tech">
                        <span>{tEnum(rep.spec.origin_mode ?? "SINGLE_ORIGIN")}</span>
                        <span>·</span>
                        <span>{fmtTime(rep.created_at, true)}</span>
                      </div>
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      <StatusBadge status={rep.status} />
                      {canSimRun && (
                        <button
                          type="button"
                          data-testid={`delete-replay-btn-${rep.id}`}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            void handleDeleteReplay(rep.id);
                          }}
                          aria-label={tx("删除回放", "Delete")}
                          className="text-muted-foreground hover:text-red-500 cursor-pointer p-0.5"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </Card>
      </div>

      {/* Right Column: KPI Summary + Trajectory & Drawdown */}
      <div className="lg:col-span-8 space-y-4">
        {errorMsg && (
          <Card className="p-3 border-red-500/40 bg-red-500/10 text-xs text-red-700 dark:text-red-300">
            {errorMsg}
          </Card>
        )}

        {!selectedReplay ? (
          <EmptyState
            title={tx("选择或新建一条面板回放", "Select or run a panel replay")}
          />
        ) : (
          <>
            <div className="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-7 gap-2.5">
              <div data-testid="replay-kpi-terminal">
                <StatCard
                  label={tx("终值倍数", "Terminal")}
                  value={fmtMult(metrics?.terminalMultiple)}
                />
              </div>
              <div data-testid="replay-kpi-drawdown">
                <StatCard
                  label={tx("最大回撤", "Max DD")}
                  value={fmtPct(metrics?.maxDrawdown)}
                />
              </div>
              <div data-testid="replay-kpi-median">
                <StatCard
                  label={tx("中位倍数", "Median")}
                  value={fmtMult(metrics?.medianMultiple)}
                />
              </div>
              <div data-testid="replay-kpi-p10">
                <StatCard
                  label="P10"
                  value={fmtMult(metrics?.p10Multiple)}
                />
              </div>
              <div data-testid="replay-kpi-p90">
                <StatCard
                  label="P90"
                  value={fmtMult(metrics?.p90Multiple)}
                />
              </div>
              <div data-testid="replay-kpi-win-ratio">
                <StatCard
                  label={tx("正向占比", "Win Ratio")}
                  value={fmtPct(metrics?.positiveOriginRatio)}
                />
              </div>
              <div data-testid="replay-kpi-origins">
                <StatCard
                  label={tx("起跑点数", "Origins")}
                  value={fmtNum(metrics?.originCount, 0)}
                />
              </div>
            </div>

            <Card className="p-4 space-y-2.5" data-testid="panel-replay-chart">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs font-semibold">
                  <span>{selectedReplay.name}</span>
                  <Badge variant="outline">
                    {tEnum(selectedReplay.spec.origin_mode ?? "SINGLE_ORIGIN")}
                  </Badge>
                </div>
                {selectedReplay.spec.panel_dataset && (
                  <Badge variant="outline" className="font-mono-tech">
                    {selectedReplay.spec.panel_dataset}
                  </Badge>
                )}
              </div>

              {loadingSeries ? (
                <div className="h-80 flex items-center justify-center text-xs text-muted-foreground">
                  {tx("加载中…", "Loading…")}
                </div>
              ) : (
                <div className="h-80 w-full">
                  <EChartsWidget
                    widget={chartWidget}
                    data={chartData}
                    isDark={isDark}
                  />
                </div>
              )}
            </Card>
          </>
        )}
      </div>
    </div>
  );
}
