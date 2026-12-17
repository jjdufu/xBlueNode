import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  GitBranch,
  History,
  Play,
  Plus,
  RefreshCw,
  Trash2,
  TrendingUp,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import type {
  ForecastModelKind,
  ForecastReconciliation,
} from "@/lib/api/enums";
import {
  analyticsApi,
  type AnalyticsCatalogResponse,
  type ForecastHierarchyEdge,
  type ForecastRunRecord,
  type ForecastRunRequest,
  type ForecastRunResponse,
} from "@/lib/api/analytics";
import type { WidgetDataResponse, WidgetRecord } from "@/lib/api/xblueview";
import { EChartsWidget } from "@/components/xblueview/widgets/EChartsWidget";
import {
  ActionChip,
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  NumberInput,
  Select,
  StatusBadge,
} from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface ForecastPanelProps {
  catalog: AnalyticsCatalogResponse;
}

const FORECAST_MODELS: readonly ForecastModelKind[] = [
  "AUTO_ARIMA",
  "AUTO_ETS",
  "AUTO_THETA",
  "SEASONAL_NAIVE",
  "LIGHTGBM_CONFORMAL",
];

const RECONCILIATION_STRATEGIES: readonly ForecastReconciliation[] = [
  "NONE",
  "BOTTOM_UP",
  "TOP_DOWN",
  "MINT_SHRINK",
];

interface HierarchyRow {
  id: string;
  parent_id: string;
  child_id: string;
}

function formatSciError(val: number): string {
  if (!Number.isFinite(val)) return "-";
  if (val === 0) return "0.00e+0";
  if (Math.abs(val) < 1e-3) return val.toExponential(2);
  return val.toFixed(6);
}

export function ForecastPanel({ catalog }: ForecastPanelProps) {
  const { locale, tx, fmtNum, fmtTime } = useI18n();

  const [datasetName, setDatasetName] = useState<string>("");
  const [timeCol, setTimeCol] = useState<string>("ds");
  const [entityCol, setEntityCol] = useState<string>("entity_id");
  const [valueCol, setValueCol] = useState<string>("y");
  const [modelKind, setModelKind] = useState<ForecastModelKind>("AUTO_ARIMA");
  const [reconciliation, setReconciliation] =
    useState<ForecastReconciliation>("BOTTOM_UP");
  const [horizonSteps, setHorizonSteps] = useState<number>(7);
  const [embargoSteps, setEmbargoSteps] = useState<number>(0);
  const [conformalAlpha, setConformalAlpha] = useState<number>(0.1);
  const [hierarchyRows, setHierarchyRows] = useState<HierarchyRow[]>([]);

  const [running, setRunning] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [result, setResult] = useState<ForecastRunResponse | null>(null);
  const [selectedEntity, setSelectedEntity] = useState<string>("");

  const [runs, setRuns] = useState<ForecastRunRecord[]>([]);
  const [runsLoading, setRunsLoading] = useState<boolean>(false);

  const selectedDatasetNode = useMemo(
    () => catalog.datasets.find((d) => d.name === datasetName) ?? null,
    [catalog.datasets, datasetName]
  );

  const datasetColumns = useMemo(
    () => selectedDatasetNode?.columns ?? [],
    [selectedDatasetNode]
  );

  useEffect(() => {
    if (!datasetName && catalog.datasets.length > 0) {
      const first = catalog.datasets[0]!;
      setDatasetName(first.name);
    }
  }, [catalog.datasets, datasetName]);

  useEffect(() => {
    if (!selectedDatasetNode || selectedDatasetNode.columns.length === 0) return;
    const cols = selectedDatasetNode.columns;
    const inferredTime =
      cols.find((c) => c.data_type === "DATE" || c.data_type === "TIMESTAMP")
        ?.column_name ??
      cols.find((c) => /time|date|ts|ds|day|month/i.test(c.column_name))
        ?.column_name ??
      cols[0]?.column_name ??
      "ds";
    const inferredValue =
      cols.find(
        (c) =>
          c.data_type === "FLOAT64" ||
          c.data_type === "DECIMAL" ||
          c.data_type === "INT64"
      )?.column_name ??
      cols[cols.length - 1]?.column_name ??
      "y";
    const inferredEntity =
      cols.find(
        (c) =>
          c.column_name !== inferredTime &&
          c.column_name !== inferredValue &&
          c.data_type === "STRING"
      )?.column_name ??
      cols.find(
        (c) =>
          c.column_name !== inferredTime && c.column_name !== inferredValue
      )?.column_name ??
      "entity_id";

    setTimeCol(inferredTime);
    setEntityCol(inferredEntity);
    setValueCol(inferredValue);
  }, [selectedDatasetNode]);

  const loadRuns = useCallback(async () => {
    setRunsLoading(true);
    try {
      const res = await analyticsApi.listForecastRuns(25);
      setRuns(Array.isArray(res) ? res : []);
    } catch {
      setRuns([]);
    } finally {
      setRunsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadRuns();
  }, [loadRuns]);

  const handleAddHierarchyRow = () => {
    setHierarchyRows((prev) => [
      ...prev,
      {
        id: `edge-${Date.now()}-${prev.length}`,
        parent_id: "TOTAL",
        child_id: "",
      },
    ]);
  };

  const handleRunForecast = async () => {
    const cleanDataset = datasetName.trim();
    if (!cleanDataset) {
      setErrorMsg(tx("请选择预测数据集", "Dataset is required"));
      return;
    }
    const cleanEdges: ForecastHierarchyEdge[] = hierarchyRows
      .filter((r) => r.parent_id.trim() && r.child_id.trim())
      .map((r) => ({
        parent_id: r.parent_id.trim(),
        child_id: r.child_id.trim(),
      }));

    const payload: ForecastRunRequest = {
      dataset_name: cleanDataset,
      time_col: timeCol.trim() || "ds",
      entity_col: entityCol.trim() || "entity_id",
      value_col: valueCol.trim() || "y",
      model_kind: modelKind,
      reconciliation,
      horizon_steps: Math.max(1, Math.round(horizonSteps)),
      embargo_steps: Math.max(0, Math.round(embargoSteps)),
      conformal_alpha:
        conformalAlpha > 0 && conformalAlpha < 1 ? conformalAlpha : null,
      ...(cleanEdges.length > 0 ? { hierarchy_edges: cleanEdges } : {}),
    };

    setRunning(true);
    setErrorMsg(null);
    try {
      const res = await analyticsApi.runForecast(payload);
      setResult(res);
      const firstEntity = res.points?.[0]?.entity_id ?? "";
      setSelectedEntity(firstEntity);
      void loadRuns();
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("预测运行失败", "Forecast execution failed")
      );
    } finally {
      setRunning(false);
    }
  };

  const entityList = useMemo(() => {
    if (!result || !Array.isArray(result.points)) return [];
    const seen = new Set<string>();
    const ordered: string[] = [];
    for (const pt of result.points) {
      if (pt.entity_id && !seen.has(pt.entity_id)) {
        seen.add(pt.entity_id);
        ordered.push(pt.entity_id);
      }
    }
    return ordered;
  }, [result]);

  const effectiveEntity =
    selectedEntity && entityList.includes(selectedEntity)
      ? selectedEntity
      : (entityList[0] ?? "");

  const hierarchyGroups = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const row of hierarchyRows) {
      const p = row.parent_id.trim();
      const c = row.child_id.trim();
      if (!p || !c) continue;
      const list = map.get(p) ?? [];
      if (!list.includes(c)) list.push(c);
      map.set(p, list);
    }
    return map;
  }, [hierarchyRows]);

  const entityPoints = useMemo(() => {
    if (!result || !Array.isArray(result.points)) return [];
    if (!effectiveEntity) return result.points;
    return result.points.filter((pt) => pt.entity_id === effectiveEntity);
  }, [effectiveEntity, result]);

  const parentChildRollupRows = useMemo(() => {
    if (!result || !effectiveEntity) return [];
    const children = hierarchyGroups.get(effectiveEntity);
    if (!children || children.length === 0) return [];
    const byStep = new Map<string, { parentHat: number; childSum: number }>();
    for (const pt of result.points) {
      if (pt.entity_id === effectiveEntity) {
        const cur = byStep.get(pt.step) ?? { parentHat: 0, childSum: 0 };
        cur.parentHat = pt.y_hat;
        byStep.set(pt.step, cur);
      } else if (children.includes(pt.entity_id)) {
        const cur = byStep.get(pt.step) ?? { parentHat: 0, childSum: 0 };
        cur.childSum += pt.y_hat;
        byStep.set(pt.step, cur);
      }
    }
    return Array.from(byStep.entries()).map(([step, vals]) => ({
      step,
      parentHat: vals.parentHat,
      childSum: vals.childSum,
      absDiff: Math.abs(vals.parentHat - vals.childSum),
    }));
  }, [effectiveEntity, hierarchyGroups, result]);

  const chartWidget = useMemo<WidgetRecord>(() => {
    const nowIso = new Date().toISOString();
    return {
      id: "analytics-forecast-chart",
      tenant_id: "default",
      dashboard_id: "analytics-forecast",
      widget_kind: "LINE_CHART",
      title: effectiveEntity
        ? `${effectiveEntity} · ${translateV7StudioGraphEnum(result?.model_kind ?? modelKind, locale)}`
        : tx("时序预测曲线", "Forecast Series"),
      position: { x: 0, y: 0, w: 12, h: 6 },
      data_source: { kind: "STATIC" },
      encoding: { x: "step", y: ["y_hat"] },
      options: {
        ...(result?.empirical_coverage !== undefined &&
        result.empirical_coverage !== null
          ? { empirical_coverage: result.empirical_coverage }
          : {}),
        conformal_alpha: conformalAlpha,
      },
      drill: [],
      refresh_mode: "MANUAL",
      refresh_seconds: 0,
      deps: {
        dataset_ids: [],
        type_names: [],
        metrics: [],
        alerts: false,
        scenario_ids: [],
      },
      created_at: nowIso,
      updated_at: nowIso,
    };
  }, [conformalAlpha, effectiveEntity, locale, modelKind, result, tx]);

  const chartData = useMemo<WidgetDataResponse | null>(() => {
    if (entityPoints.length === 0) return null;
    return {
      columns: [
        { name: "step", data_type: "STRING" },
        { name: "y_hat", data_type: "FLOAT64" },
        { name: "pred_lower", data_type: "FLOAT64" },
        { name: "pred_upper", data_type: "FLOAT64" },
      ],
      rows: entityPoints.map((pt) => [
        pt.step,
        pt.y_hat,
        pt.pred_lower ?? null,
        pt.pred_upper ?? null,
      ]),
      row_count: entityPoints.length,
      truncated: false,
      generated_at: new Date().toISOString(),
      data_version: result?.run_id ?? "forecast",
      drill_level: 0,
    };
  }, [entityPoints, result?.run_id]);

  const reconciliationPassed =
    result !== null && result.max_reconciliation_error < 1e-6;

  return (
    <div
      className="flex flex-1 min-h-0 flex-col gap-3 overflow-y-auto pr-0.5 pb-2"
      data-testid="forecast-panel"
    >
      {/* Configuration Card */}
      <Card className="p-3 space-y-3 shrink-0">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2">
          <div className="flex items-center gap-1.5 text-xs font-semibold">
            <TrendingUp className="h-3.5 w-3.5 text-xblue" />
            <span>{tx("共形层级时序预测", "Conformal Hierarchical Forecast")}</span>
          </div>
          <Button
            type="button"
            variant="primary"
            size="sm"
            disabled={running || !datasetName.trim()}
            onClick={() => void handleRunForecast()}
            data-testid="forecast-run-btn"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("预测中…", "Forecasting…") : tx("运行预测", "Run Forecast")}
          </Button>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2.5 text-xs">
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("数据集", "Dataset")}
            </label>
            {catalog.datasets.length > 0 ? (
              <Select
                value={datasetName}
                onChange={(e) => setDatasetName(e.target.value)}
                className="w-full font-mono-tech"
                data-testid="forecast-dataset-select"
              >
                {catalog.datasets.map((ds) => (
                  <option key={ds.id} value={ds.name}>
                    {ds.display_name ? `${ds.display_name} (${ds.name})` : ds.name}
                  </option>
                ))}
              </Select>
            ) : (
              <Input
                value={datasetName}
                onChange={(e) => setDatasetName(e.target.value)}
                placeholder="sales_daily"
                className="font-mono-tech"
                data-testid="forecast-dataset-select"
              />
            )}
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("时间列", "Time Column")}
            </label>
            {datasetColumns.length > 0 ? (
              <Select
                value={timeCol}
                onChange={(e) => setTimeCol(e.target.value)}
                className="w-full font-mono-tech"
                data-testid="forecast-time-col-select"
              >
                {datasetColumns.map((col) => (
                  <option key={col.column_name} value={col.column_name}>
                    {col.column_name}
                  </option>
                ))}
              </Select>
            ) : (
              <Input
                value={timeCol}
                onChange={(e) => setTimeCol(e.target.value)}
                placeholder="ds"
                className="font-mono-tech"
              />
            )}
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("实体列", "Entity Column")}
            </label>
            {datasetColumns.length > 0 ? (
              <Select
                value={entityCol}
                onChange={(e) => setEntityCol(e.target.value)}
                className="w-full font-mono-tech"
                data-testid="forecast-entity-col-select"
              >
                {datasetColumns.map((col) => (
                  <option key={col.column_name} value={col.column_name}>
                    {col.column_name}
                  </option>
                ))}
              </Select>
            ) : (
              <Input
                value={entityCol}
                onChange={(e) => setEntityCol(e.target.value)}
                placeholder="entity_id"
                className="font-mono-tech"
              />
            )}
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("数值列", "Value Column")}
            </label>
            {datasetColumns.length > 0 ? (
              <Select
                value={valueCol}
                onChange={(e) => setValueCol(e.target.value)}
                className="w-full font-mono-tech"
                data-testid="forecast-value-col-select"
              >
                {datasetColumns.map((col) => (
                  <option key={col.column_name} value={col.column_name}>
                    {col.column_name}
                  </option>
                ))}
              </Select>
            ) : (
              <Input
                value={valueCol}
                onChange={(e) => setValueCol(e.target.value)}
                placeholder="y"
                className="font-mono-tech"
              />
            )}
          </div>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5 text-xs">
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("预测模型", "Model")}
            </label>
            <Select
              value={modelKind}
              onChange={(e) => {
                const next = e.target.value as ForecastModelKind;
                setModelKind(next);
                if (next === "LIGHTGBM_CONFORMAL" && embargoSteps < horizonSteps) {
                  setEmbargoSteps(horizonSteps);
                }
              }}
              className="w-full"
              data-testid="forecast-model-select"
            >
              {FORECAST_MODELS.map((m) => (
                <option key={m} value={m}>
                  {translateV7StudioGraphEnum(m, locale)}
                </option>
              ))}
            </Select>
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("层级协调", "Reconciliation")}
            </label>
            <Select
              value={reconciliation}
              onChange={(e) =>
                setReconciliation(e.target.value as ForecastReconciliation)
              }
              className="w-full"
              data-testid="forecast-reconciliation-select"
            >
              {RECONCILIATION_STRATEGIES.map((rec) => (
                <option key={rec} value={rec}>
                  {translateV7StudioGraphEnum(rec, locale)}
                </option>
              ))}
            </Select>
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("预测步长", "Horizon")}
            </label>
            <NumberInput
              value={horizonSteps}
              onChange={setHorizonSteps}
              min={1}
              max={365}
              step={1}
              aria-label={tx("预测步长", "Horizon")}
              data-testid="forecast-horizon-input"
            />
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("隔离步数", "Embargo")}
            </label>
            <NumberInput
              value={embargoSteps}
              onChange={setEmbargoSteps}
              min={0}
              max={60}
              step={1}
              aria-label={tx("隔离步数", "Embargo")}
              data-testid="forecast-embargo-input"
            />
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("显著性水平", "Conformal Alpha")}
            </label>
            <NumberInput
              value={conformalAlpha}
              onChange={setConformalAlpha}
              min={0.01}
              max={0.49}
              step={0.05}
              aria-label={tx("显著性水平", "Conformal Alpha")}
              data-testid="forecast-alpha-input"
            />
          </div>
        </div>

        {/* Optional Parent-Child Hierarchy Edges */}
        <div className="space-y-1.5 text-xs pt-1 border-t border-border/70">
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1 text-muted-foreground font-medium">
              <GitBranch className="h-3.5 w-3.5 text-xblue" />
              {tx("父子层级关系（可选）", "Hierarchy Edges (Optional)")} (
              {hierarchyRows.length})
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleAddHierarchyRow}
              data-testid="forecast-add-hierarchy-edge"
            >
              <Plus className="h-3 w-3" />
              {tx("添加层级边", "Add Edge")}
            </Button>
          </div>
          {hierarchyRows.length > 0 && (
            <div className="grid grid-cols-1 md:grid-cols-2 gap-1.5">
              {hierarchyRows.map((row) => (
                <div key={row.id} className="flex items-center gap-1.5">
                  <Input
                    value={row.parent_id}
                    onChange={(e) =>
                      setHierarchyRows((prev) =>
                        prev.map((item) =>
                          item.id === row.id
                            ? { ...item, parent_id: e.target.value }
                            : item
                        )
                      )
                    }
                    placeholder="TOTAL"
                    className="h-7 font-mono-tech text-[11px]"
                  />
                  <span className="text-muted-foreground">→</span>
                  <Input
                    value={row.child_id}
                    onChange={(e) =>
                      setHierarchyRows((prev) =>
                        prev.map((item) =>
                          item.id === row.id
                            ? { ...item, child_id: e.target.value }
                            : item
                        )
                      )
                    }
                    placeholder="REGION_EAST"
                    className="h-7 font-mono-tech text-[11px]"
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      setHierarchyRows((prev) =>
                        prev.filter((item) => item.id !== row.id)
                      )
                    }
                    aria-label={tx("移除层级边", "Remove edge")}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </div>
              ))}
            </div>
          )}
        </div>

        {errorMsg && (
          <div
            data-testid="forecast-error-banner"
            className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
          >
            {errorMsg}
          </div>
        )}
      </Card>

      {/* Reconciliation Verification Bar */}
      {result && (
        <Card
          className="px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-xs shrink-0"
          data-testid="forecast-reconciliation-bar"
        >
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold">
              {tx("层级加总校验", "Hierarchy Reconciliation")}
            </span>
            <Badge variant="outline">
              {translateV7StudioGraphEnum(result.reconciliation, locale)}
            </Badge>
            <span className="font-mono-tech text-muted-foreground tabular-nums">
              {tx("最大误差", "Max Error")}:{" "}
              <strong className="text-foreground">
                {formatSciError(result.max_reconciliation_error)}
              </strong>
            </span>
            <Badge
              variant={reconciliationPassed ? "success" : "warning"}
              className="gap-1"
              data-testid="forecast-reconciliation-status"
            >
              {reconciliationPassed ? (
                <CheckCircle2 className="h-3 w-3" />
              ) : (
                <AlertTriangle className="h-3 w-3" />
              )}
              {reconciliationPassed
                ? tx("误差 < 1e-6 通过", "Pass (< 1e-6)")
                : tx("存在加总偏差", "Deviation")}
            </Badge>
          </div>
          <div className="flex items-center gap-1.5 font-mono-tech text-[11px] text-muted-foreground">
            <Badge variant="neutral">
              {translateV7StudioGraphEnum(result.model_kind, locale)}
            </Badge>
            <span>{fmtNum(result.points.length, 0)} pts</span>
            <span>{result.duration_ms} ms</span>
          </div>
        </Card>
      )}

      {/* Forecast Conformal Chart & Hierarchy Drill-down */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-3 min-h-[300px]">
        <Card className="xl:col-span-8 p-3 flex flex-col gap-2 min-h-[300px]">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold">
              {tx("预测曲线与共形置信带", "Forecast & Conformal Interval")}
            </span>
            {entityList.length > 0 && (
              <div
                className="flex flex-wrap items-center gap-1"
                data-testid="forecast-entity-drilldown"
              >
                {entityList.map((ent) => {
                  const isParent = hierarchyGroups.has(ent);
                  return (
                    <ActionChip
                      key={ent}
                      size="xs"
                      active={effectiveEntity === ent}
                      onClick={() => setSelectedEntity(ent)}
                      data-testid={`forecast-entity-chip-${ent}`}
                    >
                      {isParent ? "▾ " : ""}
                      {ent}
                    </ActionChip>
                  );
                })}
              </div>
            )}
          </div>

          <div className="flex-1 min-h-[240px]">
            {chartData ? (
              <EChartsWidget widget={chartWidget} data={chartData} />
            ) : (
              <EmptyState
                title={tx(
                  "配置模型与列映射后运行预测查看共形置信带",
                  "Run a forecast to visualize conformal confidence intervals"
                )}
              />
            )}
          </div>

          {parentChildRollupRows.length > 0 && (
            <div className="rounded-md border border-border overflow-x-auto">
              <table className="w-full text-[11px] border-collapse font-mono-tech">
                <thead>
                  <tr className="border-b border-border bg-muted/25 text-left text-muted-foreground">
                    <th className="px-2 py-1">{tx("步长", "Step")}</th>
                    <th className="px-2 py-1 text-right">
                      {tx("父节点预测", "Parent")}
                    </th>
                    <th className="px-2 py-1 text-right">
                      {tx("子节点加总", "Children Sum")}
                    </th>
                    <th className="px-2 py-1 text-right">
                      {tx("绝对偏差", "Abs Diff")}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border">
                  {parentChildRollupRows.slice(0, 8).map((r) => (
                    <tr key={r.step}>
                      <td className="px-2 py-1">{r.step}</td>
                      <td className="px-2 py-1 text-right tabular-nums">
                        {fmtNum(r.parentHat, 3)}
                      </td>
                      <td className="px-2 py-1 text-right tabular-nums">
                        {fmtNum(r.childSum, 3)}
                      </td>
                      <td
                        className={cn(
                          "px-2 py-1 text-right tabular-nums",
                          r.absDiff < 1e-6
                            ? "text-emerald-600 dark:text-emerald-400"
                            : "text-amber-600 dark:text-amber-400"
                        )}
                      >
                        {formatSciError(r.absDiff)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </Card>

        {/* Recent Forecast Runs */}
        <Card
          className="xl:col-span-4 p-3 flex flex-col gap-2 min-h-[260px]"
          data-testid="forecast-runs-history"
        >
          <div className="flex items-center justify-between gap-2 border-b border-border pb-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-semibold">
              <History className="h-3.5 w-3.5 text-xblue" />
              {tx("历史预测记录", "Forecast Runs")} ({runs.length})
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={runsLoading}
              onClick={() => void loadRuns()}
              aria-label={tx("刷新历史", "Refresh History")}
            >
              <RefreshCw
                className={cn("h-3 w-3", runsLoading && "animate-spin")}
              />
            </Button>
          </div>

          {runs.length === 0 ? (
            <EmptyState
              title={tx("暂无历史预测任务", "No forecast runs yet")}
              className="py-8"
            />
          ) : (
            <div className="flex-1 overflow-y-auto space-y-1.5 pr-0.5">
              {runs.map((run) => (
                <div
                  key={run.id}
                  className="rounded-md border border-border bg-muted/20 p-2 text-xs space-y-1"
                >
                  <div className="flex items-center justify-between gap-1.5">
                    <span className="font-mono-tech font-medium truncate">
                      {run.dataset_name}
                    </span>
                    <StatusBadge status={run.status} />
                  </div>
                  <div className="flex flex-wrap items-center gap-1 text-[10px]">
                    <Badge variant="outline">
                      {translateV7StudioGraphEnum(run.model_kind, locale)}
                    </Badge>
                    <Badge variant="neutral">
                      {translateV7StudioGraphEnum(run.reconciliation, locale)}
                    </Badge>
                    <span className="font-mono-tech text-muted-foreground">
                      H={run.horizon_steps}
                    </span>
                  </div>
                  <div className="text-[10px] font-mono-tech text-muted-foreground">
                    {fmtTime(run.created_at, true)}
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card>
      </div>
    </div>
  );
}
