import { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router";
import {
  Award,
  BarChart3,
  Code2,
  FileSearch,
  Globe,
  Network,
  Play,
  Sparkles,
  TableProperties,
  TrendingUp,
  Wand2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { copyTextToClipboard } from "@/lib/utils";
import { MODULE_META } from "@/modules/meta";
import {
  analyticsApi,
  type AnalyticsCatalogResponse,
  type AxqlCompilePlan,
  type AxqlGraphPayload,
  type CatalogDatasetNode,
  type ExplainResult,
  type MetricDef,
  type PivotSpec,
  type QueryColumn,
  type QueryHistoryEntry,
  type QueryParamSpec,
  type SavedQuery,
} from "@/lib/api/analytics";
import { ChartPanel } from "@/components/analytics/ChartPanel";
import { FederatedFacetBadge } from "@/components/analytics/FederatedFacetBadge";
import { ForecastPanel } from "@/components/analytics/ForecastPanel";
import { TemporalWindowSlider } from "@/components/analytics/TemporalWindowSlider";
import { registerAnalyticsCopilotContext } from "@/lib/copilotBridge";
import {
  ChartStudioPanel,
  type ChartStudioSeed,
} from "@/components/analytics/ChartStudioPanel";
import { DataApiManager } from "@/components/analytics/DataApiManager";
import { MetricManager } from "@/components/analytics/MetricManager";
import {
  PinToDashboardModal,
  type PinChartDraftSpec,
} from "@/components/analytics/PinToDashboardModal";
import { PivotBuilder } from "@/components/analytics/PivotBuilder";
import { ResultGrid } from "@/components/analytics/ResultGrid";
import { SchemaTree } from "@/components/analytics/SchemaTree";
import { SqlEditor } from "@/components/analytics/SqlEditor";
import { TransformWizard } from "@/components/analytics/TransformWizard";
import { ResizableWorkspace } from "@/components/ui/ResizableWorkspace";
import {
  AlertBanner,
  Button,
  Card,
  Input,
  PageHeader,
  SegmentedControl,
  Textarea,
} from "@/components/ui/primitives";
import { AxQueryPage } from "@/pages/AxQueryPage";

type StudioTab =
  | "ask"
  | "sql"
  | "axql"
  | "chart"
  | "pivot"
  | "forecast"
  | "metrics"
  | "transform"
  | "data-api";

type AxqlResultViewMode = "table" | "graph" | "split";

function extractAxqlParamNames(axql: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const re = /(?:^|[^:]):([a-zA-Z_][a-zA-Z0-9_]*)|\$([a-zA-Z_][a-zA-Z0-9_]*)/g;
  let m: RegExpExecArray | null = re.exec(axql);
  while (m !== null) {
    const name = m[1] ?? m[2] ?? "";
    if (name && !seen.has(name)) {
      seen.add(name);
      out.push(name);
    }
    m = re.exec(axql);
  }
  return out;
}

function resolveAnalyticsTab(rawTab: string | null): StudioTab {
  const normalized = (rawTab ?? "").trim().toLowerCase();
  if (normalized === "axql") {
    return "axql";
  }
  if (normalized === "ask" || normalized === "query" || normalized === "qa") {
    return "ask";
  }
  if (
    normalized === "chart" ||
    normalized === "studio" ||
    normalized === "visualize"
  ) {
    return "chart";
  }
  if (normalized === "pivot") {
    return "pivot";
  }
  if (normalized === "forecast") {
    return "forecast";
  }
  if (normalized === "metrics" || normalized === "semantic") {
    return "metrics";
  }
  if (normalized === "transform" || normalized === "federation") {
    return "transform";
  }
  if (normalized === "data-api" || normalized === "api" || normalized === "apis") {
    return "data-api";
  }
  return "sql";
}

const EMPTY_CATALOG: AnalyticsCatalogResponse = {
  datasets: [],
  platform_views: [],
  live_connections: [],
};

function pickInitialDatasetSql(datasets: CatalogDatasetNode[]): string {
  if (datasets.length === 0) {
    return "";
  }
  const smallNonBench = datasets.find(
    (d) => !/bench|10m|million/i.test(d.name) && d.row_count <= 100_000
  );
  const chosen = smallNonBench ?? datasets[0];
  return chosen ? `SELECT * FROM ${chosen.name} LIMIT 20` : "";
}

const LazyAxqlGraphSurface = lazy(
  () => import("@/components/analytics/AxqlGraphSurface")
);

export function AnalyticsStudioPage() {
  const { tx } = useI18n();
  const [searchParams, setSearchParams] = useSearchParams();
  const tabParam = searchParams.get("tab");
  const userEditedSqlRef = useRef(false);

  const [activeTab, setActiveTab] = useState<StudioTab>(() =>
    resolveAnalyticsTab(tabParam)
  );
  const [catalog, setCatalog] =
    useState<AnalyticsCatalogResponse>(EMPTY_CATALOG);
  const [catalogLoading, setCatalogLoading] = useState(false);

  const [metrics, setMetrics] = useState<MetricDef[]>([]);
  const [savedQueries, setSavedQueries] = useState<SavedQuery[]>([]);
  const [historyEntries, setHistoryEntries] = useState<QueryHistoryEntry[]>([]);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);

  // SQL workspace state
  const [sqlText, setSqlText] = useState("");
  const [sqlRunning, setSqlRunning] = useState(false);
  const [sqlExplaining, setSqlExplaining] = useState(false);
  const [explainResult, setExplainResult] = useState<ExplainResult | null>(
    null
  );
  const [sqlError, setSqlError] = useState<string | null>(null);

  // Pivot workspace state
  const [selectedPivotDataset, setSelectedPivotDataset] = useState<string>("");

  // SQL-tab isolated result grid & chart state
  const [resultColumns, setResultColumns] = useState<QueryColumn[]>([]);
  const [resultRows, setResultRows] = useState<Record<string, unknown>[]>([]);
  const [resultRowCount, setResultRowCount] = useState<number>(0);
  const [resultTruncated, setResultTruncated] = useState<boolean>(false);
  const [resultDurationMs, setResultDurationMs] = useState<number | null>(null);
  const [resultExecutedSql, setResultExecutedSql] = useState<string>("");
  const [chartStudioSeed, setChartStudioSeed] =
    useState<ChartStudioSeed | null>(null);
  const [pinDraft, setPinDraft] = useState<PinChartDraftSpec | null>(null);
  const [dataApiSeedSql, setDataApiSeedSql] = useState<string | null>(null);

  // AxQL 2.0 federated + topology state
  const [axqlText, setAxqlText] = useState<string>(
    "SELECT GRAPH\nFROM MATCH (a)-[r]->(b)\nLIMIT 100"
  );
  const [axqlSubgraph, setAxqlSubgraph] = useState<string>("main");
  const [axqlParams, setAxqlParams] = useState<Record<string, string>>({});
  const [axqlRunning, setAxqlRunning] = useState<boolean>(false);
  const [axqlCompiling, setAxqlCompiling] = useState<boolean>(false);
  const [axqlPlan, setAxqlPlan] = useState<AxqlCompilePlan | null>(null);
  const [axqlGraph, setAxqlGraph] = useState<AxqlGraphPayload | null>(null);
  const [axqlColumns, setAxqlColumns] = useState<QueryColumn[]>([]);
  const [axqlRows, setAxqlRows] = useState<Record<string, unknown>[]>([]);
  const [axqlRowCount, setAxqlRowCount] = useState<number>(0);
  const [axqlDurationMs, setAxqlDurationMs] = useState<number | null>(null);
  const [axqlViewMode, setAxqlViewMode] =
    useState<AxqlResultViewMode>("split");
  const [axqlError, setAxqlError] = useState<string | null>(null);
  const [axqlTemporalHighlightIds, setAxqlTemporalHighlightIds] = useState<
    Set<string>
  >(new Set());

  useEffect(() => {
    setActiveTab(resolveAnalyticsTab(tabParam));
  }, [tabParam]);

  const handleSwitchTab = (next: StudioTab) => {
    setActiveTab(next);
    const updated = new URLSearchParams(searchParams);
    if (next === "sql") {
      updated.delete("tab");
    } else {
      updated.set("tab", next);
    }
    setSearchParams(updated, { replace: true });
  };

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    setWorkspaceError(null);
    try {
      const res = await analyticsApi.getCatalog();
      const normalized: AnalyticsCatalogResponse = {
        datasets: Array.isArray(res?.datasets) ? res.datasets : [],
        platform_views: Array.isArray(res?.platform_views)
          ? res.platform_views
          : [],
        live_connections: Array.isArray(res?.live_connections)
          ? res.live_connections
          : [],
      };
      setCatalog(normalized);
      if (normalized.datasets.length > 0 && !userEditedSqlRef.current) {
        setSqlText(pickInitialDatasetSql(normalized.datasets));
      }
      if (normalized.datasets[0]) {
        setSelectedPivotDataset((prev) => prev || normalized.datasets[0]!.name);
      }
    } catch (err) {
      setCatalog(EMPTY_CATALOG);
      setWorkspaceError(
        err instanceof Error
          ? err.message
          : tx("加载数据目录失败", "Failed to load catalog")
      );
    } finally {
      setCatalogLoading(false);
    }
  }, [tx]);

  const loadMetrics = useCallback(async () => {
    try {
      const res = await analyticsApi.listMetrics();
      setMetrics(Array.isArray(res) ? res : []);
    } catch (err) {
      setMetrics([]);
      setWorkspaceError(
        err instanceof Error
          ? err.message
          : tx("加载指标列表失败", "Failed to load metrics")
      );
    }
  }, [tx]);

  const loadSavedAndHistory = useCallback(async () => {
    const [savedRes, histRes] = await Promise.allSettled([
      analyticsApi.listSavedQueries(),
      analyticsApi.listHistory({ limit: 30 }),
    ]);
    if (savedRes.status === "fulfilled") {
      setSavedQueries(Array.isArray(savedRes.value) ? savedRes.value : []);
    } else {
      setSavedQueries([]);
      setWorkspaceError(
        savedRes.reason instanceof Error
          ? savedRes.reason.message
          : tx("加载已保存查询失败", "Failed to load saved queries")
      );
    }
    if (histRes.status === "fulfilled") {
      setHistoryEntries(
        Array.isArray(histRes.value?.items) ? histRes.value.items : []
      );
    } else {
      setHistoryEntries([]);
      setWorkspaceError(
        histRes.reason instanceof Error
          ? histRes.reason.message
          : tx("加载查询历史失败", "Failed to load query history")
      );
    }
  }, [tx]);

  useEffect(() => {
    void loadCatalog();
    void loadMetrics();
    void loadSavedAndHistory();
  }, [loadCatalog, loadMetrics, loadSavedAndHistory]);

  useEffect(() => {
    registerAnalyticsCopilotContext({
      datasetNames: catalog.datasets.map((d) => d.name),
      applySql: (sql) => {
        userEditedSqlRef.current = true;
        setSqlText(sql);
        setActiveTab("sql");
        setSearchParams(
          (prev) => {
            const next = new URLSearchParams(prev);
            next.set("tab", "sql");
            return next;
          },
          { replace: true }
        );
      },
    });
    return () => registerAnalyticsCopilotContext(null);
  }, [catalog.datasets, setSearchParams]);

  const handleChangeSql = (nextSql: string) => {
    userEditedSqlRef.current = true;
    setSqlText(nextSql);
  };

  const handleRunSql = async (opts: {
    sql: string;
    params: Record<string, unknown>;
    maxRows: number;
    allowLive: boolean;
    revealPii: boolean;
  }) => {
    setSqlRunning(true);
    setSqlError(null);
    try {
      const hasParams = Object.keys(opts.params).length > 0;
      const res = await analyticsApi.runSql({
        sql: opts.sql,
        ...(hasParams ? { params: opts.params } : {}),
        max_rows: opts.maxRows,
        allow_live: opts.allowLive,
        ...(opts.revealPii ? { reveal_pii: true } : {}),
      });
      setResultColumns(Array.isArray(res.columns) ? res.columns : []);
      setResultRows(Array.isArray(res.rows) ? res.rows : []);
      setResultRowCount(
        typeof res.row_count === "number" ? res.row_count : res.rows.length
      );
      setResultTruncated(Boolean(res.truncated));
      setResultDurationMs(res.duration_ms);
      setResultExecutedSql(res.sql);
      void loadSavedAndHistory();
    } catch (err) {
      setSqlError(err instanceof Error ? err.message : String(err));
    } finally {
      setSqlRunning(false);
    }
  };

  const handleExplainSql = async (opts: {
    sql: string;
    params: Record<string, unknown>;
    maxRows: number;
    allowLive: boolean;
    revealPii: boolean;
  }) => {
    setSqlExplaining(true);
    setSqlError(null);
    try {
      const hasParams = Object.keys(opts.params).length > 0;
      const res = await analyticsApi.explainSql({
        sql: opts.sql,
        ...(hasParams ? { params: opts.params } : {}),
        max_rows: opts.maxRows,
        allow_live: opts.allowLive,
        ...(opts.revealPii ? { reveal_pii: true } : {}),
      });
      setExplainResult(res);
    } catch (err) {
      setSqlError(err instanceof Error ? err.message : String(err));
    } finally {
      setSqlExplaining(false);
    }
  };

  const handleSaveSqlQuery = async (opts: {
    name: string;
    sql: string;
    parameters: QueryParamSpec[];
    shared: boolean;
  }) => {
    await analyticsApi.createSavedQuery({
      name: opts.name,
      kind: "SQL",
      spec: { sql: opts.sql },
      parameters: opts.parameters,
      shared: opts.shared,
    });
    await loadSavedAndHistory();
  };

  const handleSavePivotQuery = async (name: string, spec: PivotSpec) => {
    const specRecord: Record<string, unknown> = { ...spec };
    await analyticsApi.createSavedQuery({
      name,
      kind: "PIVOT",
      spec: specRecord,
      parameters: [],
      shared: true,
    });
    await loadSavedAndHistory();
  };

  const handleLoadSavedQuery = (sq: SavedQuery) => {
    if (typeof sq.spec?.sql === "string") {
      userEditedSqlRef.current = true;
      setSqlText(sq.spec.sql);
      handleSwitchTab("sql");
    } else if (sq.kind === "PIVOT" && typeof sq.spec?.dataset === "string") {
      setSelectedPivotDataset(sq.spec.dataset);
      handleSwitchTab("pivot");
    }
  };

  const handleDeleteSavedQuery = async (id: string) => {
    try {
      await analyticsApi.deleteSavedQuery(id);
      await loadSavedAndHistory();
    } catch {
      // Ignore delete error gracefully
    }
  };

  const axqlParamNames = extractAxqlParamNames(axqlText);

  const buildResolvedAxqlParams = (): Record<string, unknown> | undefined => {
    if (axqlParamNames.length === 0) return undefined;
    const out: Record<string, unknown> = {};
    for (const key of axqlParamNames) {
      const raw = (axqlParams[key] ?? "").trim();
      if (raw === "true") out[key] = true;
      else if (raw === "false") out[key] = false;
      else if (raw !== "" && /^-?\d+(\.\d+)?$/.test(raw)) out[key] = Number(raw);
      else out[key] = raw;
    }
    return out;
  };

  const handleCompileAxql = async () => {
    if (!axqlText.trim() || axqlCompiling) return;
    setAxqlCompiling(true);
    setAxqlError(null);
    try {
      const params = buildResolvedAxqlParams();
      const plan = await analyticsApi.compileAxql({
        axql: axqlText,
        ...(params ? { params } : {}),
        ...(axqlSubgraph.trim() ? { subgraph_slug: axqlSubgraph.trim() } : {}),
      });
      setAxqlPlan(plan);
    } catch (err) {
      setAxqlError(err instanceof Error ? err.message : String(err));
    } finally {
      setAxqlCompiling(false);
    }
  };

  const handleRunAxql = async () => {
    if (!axqlText.trim() || axqlRunning) return;
    setAxqlRunning(true);
    setAxqlError(null);
    try {
      const params = buildResolvedAxqlParams();
      const res = await analyticsApi.runAxql({
        axql: axqlText,
        ...(params ? { params } : {}),
        max_rows: 200,
        ...(axqlSubgraph.trim() ? { subgraph_slug: axqlSubgraph.trim() } : {}),
      });
      setAxqlPlan(res.plan ?? null);
      setAxqlColumns(Array.isArray(res.columns) ? res.columns : []);
      setAxqlRows(Array.isArray(res.rows) ? res.rows : []);
      setAxqlRowCount(
        typeof res.row_count === "number"
          ? res.row_count
          : Array.isArray(res.rows)
            ? res.rows.length
            : 0
      );
      setAxqlDurationMs(
        typeof res.duration_ms === "number" ? res.duration_ms : null
      );
      const nextGraph =
        res.graph &&
        (Array.isArray(res.graph.nodes) || Array.isArray(res.graph.links))
          ? res.graph
          : null;
      setAxqlGraph(nextGraph);
      if (nextGraph && nextGraph.nodes.length > 0) {
        setAxqlViewMode((prev) => (prev === "table" ? "split" : prev));
      }
    } catch (err) {
      setAxqlError(err instanceof Error ? err.message : String(err));
    } finally {
      setAxqlRunning(false);
    }
  };

  const handleInsertIdentifier = (identifier: string) => {
    if (activeTab === "sql") {
      userEditedSqlRef.current = true;
      setSqlText((prev) => {
        const trimmed = prev.trimEnd();
        if (!trimmed) return identifier;
        return `${trimmed} ${identifier}`;
      });
    } else if (activeTab === "axql") {
      setAxqlText((prev) => {
        const trimmed = prev.trimEnd();
        if (!trimmed) return identifier;
        return `${trimmed} ${identifier}`;
      });
    } else {
      void copyTextToClipboard(identifier);
    }
  };

  const handleSelectForPivot = (datasetOrViewName: string) => {
    setSelectedPivotDataset(datasetOrViewName);
    handleSwitchTab("pivot");
  };

  const handleOpenChartStudio = (seed: ChartStudioSeed) => {
    setChartStudioSeed(seed);
    handleSwitchTab("chart");
  };

  return (
    <div
      className="flex flex-1 min-h-0 flex-col gap-2.5 overflow-hidden"
      data-testid="analytics-studio-page"
    >
      <PageHeader
        className="shrink-0 pb-1.5"
        title={tx(
          MODULE_META.axanalytics.label,
          MODULE_META.axanalytics.enLabel
        )}
        actions={
          <div data-testid="analytics-tabs" className="max-w-full overflow-x-auto">
            <SegmentedControl<StudioTab>
              value={activeTab}
              onChange={handleSwitchTab}
              items={[
                {
                  key: "sql",
                  label: "SQL",
                  icon: <Code2 className="h-3.5 w-3.5" />,
                  testId: "analytics-tab-sql",
                },
                {
                  key: "axql",
                  label: "AxQL",
                  icon: <Network className="h-3.5 w-3.5 text-xblue" />,
                  testId: "analytics-tab-axql",
                },
                {
                  key: "ask",
                  label: tx("智能问答", "Ask"),
                  icon: <Sparkles className="h-3.5 w-3.5 text-xblue" />,
                  testId: "analytics-tab-ask",
                },
                {
                  key: "chart",
                  label: tx("可视化制图", "Chart Studio"),
                  icon: <BarChart3 className="h-3.5 w-3.5 text-xblue" />,
                  testId: "analytics-tab-chart",
                },
                {
                  key: "pivot",
                  label: tx("透视表", "Pivot"),
                  icon: <TableProperties className="h-3.5 w-3.5" />,
                  testId: "analytics-tab-pivot",
                },
                {
                  key: "forecast",
                  label: tx("时序预测", "Forecast"),
                  icon: <TrendingUp className="h-3.5 w-3.5 text-xblue" />,
                  testId: "analytics-tab-forecast",
                },
                {
                  key: "metrics",
                  label: tx("语义指标", "Metrics"),
                  icon: <Award className="h-3.5 w-3.5" />,
                  testId: "analytics-tab-metrics",
                },
                {
                  key: "transform",
                  label: tx("增量建模", "Transforms"),
                  icon: <Wand2 className="h-3.5 w-3.5" />,
                  testId: "analytics-tab-transform",
                },
                {
                  key: "data-api",
                  label: tx("数据 API", "Data API"),
                  icon: <Globe className="h-3.5 w-3.5 text-xblue" />,
                  testId: "analytics-tab-data-api",
                },
              ]}
            />
          </div>
        }
      />

      {workspaceError && (
        <AlertBanner
          variant="error"
          data-testid="analytics-load-error-banner"
          className="shrink-0"
          action={
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => {
                void loadCatalog();
                void loadMetrics();
                void loadSavedAndHistory();
              }}
            >
              {tx("重试", "Retry")}
            </Button>
          }
        >
          {workspaceError}
        </AlertBanner>
      )}

      {activeTab === "ask" ? (
        <AxQueryPage
          embedded
          onOpenChartStudio={handleOpenChartStudio}
          onPinToDashboard={setPinDraft}
        />
      ) : (
        <div className="flex flex-1 min-h-0 overflow-hidden">
          {activeTab === "metrics" || activeTab === "data-api" ? (
            <div className="flex-1 min-w-0 min-h-0 overflow-y-auto p-1">
              {activeTab === "metrics" ? (
                <MetricManager
                  catalog={catalog}
                  metrics={metrics}
                  onRefreshMetrics={loadMetrics}
                  onOpenChartStudio={handleOpenChartStudio}
                  onPinToDashboard={setPinDraft}
                />
              ) : (
                <DataApiManager
                  seedSql={dataApiSeedSql}
                  onClearSeedSql={() => setDataApiSeedSql(null)}
                />
              )}
            </div>
          ) : (
            <ResizableWorkspace
              storageKey="axpoint.layout.analytics"
              panes={[
                {
                  id: "catalog",
                  defaultSize: 16,
                  defaultPx: 210,
                  minSize: 12,
                  minPx: 210,
                  maxSize: 32,
                collapsible: true,
                handleTestId: "resizable-handle-left",
                className: "pr-1",
                children: (
                  <SchemaTree
                    catalog={catalog}
                    loading={catalogLoading}
                    selectedPivotDataset={selectedPivotDataset}
                    onRefresh={() => void loadCatalog()}
                    onInsertIdentifier={handleInsertIdentifier}
                    onSelectForPivot={handleSelectForPivot}
                  />
                ),
              },
              {
                id: "main",
                defaultSize: 84,
                minSize: 60,
                className: "pl-1 overflow-y-auto",
                children: (
                  <div className="flex flex-1 min-h-0 flex-col h-full">
                    {activeTab === "sql" && (
                      <ResizableWorkspace
                        storageKey="axpoint.layout.analytics-sql"
                        direction="vertical"
                        panes={[
                          {
                            id: "editor",
                            defaultSize: 44,
                            minSize: 24,
                            collapsible: true,
                            className: "pb-1 overflow-y-auto",
                            children: (
                              <div className="space-y-2">
                                <SqlEditor
                                  sql={sqlText}
                                  onChangeSql={handleChangeSql}
                                  catalog={catalog}
                                  running={sqlRunning}
                                  explaining={sqlExplaining}
                                  explainResult={explainResult}
                                  onCloseExplain={() => setExplainResult(null)}
                                  onRunSql={(opts) => void handleRunSql(opts)}
                                  onExplainSql={(opts) =>
                                    void handleExplainSql(opts)
                                  }
                                  onSaveQuery={handleSaveSqlQuery}
                                  savedQueries={savedQueries}
                                  historyEntries={historyEntries}
                                  onLoadSavedQuery={handleLoadSavedQuery}
                                  onDeleteSavedQuery={(id) =>
                                    void handleDeleteSavedQuery(id)
                                  }
                                />
                                {sqlText.trim().length > 0 && (
                                  <div className="flex justify-end">
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setDataApiSeedSql(sqlText.trim());
                                        handleSwitchTab("data-api");
                                      }}
                                      className="inline-flex items-center gap-1 rounded border border-xblue/40 bg-xblue-soft/60 px-2.5 py-1 text-[11px] font-medium text-xblue hover:bg-xblue-soft transition"
                                      data-testid="publish-sql-as-data-api-btn"
                                    >
                                      <Globe className="h-3 w-3" />
                                      {tx("将当前 SQL 发布为 Data API", "Publish SQL as Data API")}
                                    </button>
                                  </div>
                                )}
                                {sqlError && (
                                  <AlertBanner
                                    variant="error"
                                    className="shrink-0 p-3"
                                    data-testid="sql-error-card"
                                  >
                                    <span className="font-mono-tech font-semibold">
                                      {tx("执行异常：", "Query error: ")}
                                    </span>
                                    {sqlError}
                                  </AlertBanner>
                                )}
                              </div>
                            ),
                          },
                          {
                            id: "results",
                            defaultSize: 56,
                            minSize: 28,
                            className: "pt-1",
                            children: (
                              <ResizableWorkspace
                                storageKey="axpoint.layout.analytics-results"
                                panes={[
                                  {
                                    id: "grid",
                                    defaultSize: 58,
                                    minSize: 28,
                                    className: "pr-1",
                                    children: (
                                      <ResultGrid
                                        columns={resultColumns}
                                        rows={resultRows}
                                        rowCount={resultRowCount}
                                        truncated={resultTruncated}
                                        durationMs={resultDurationMs}
                                        sql={resultExecutedSql}
                                        onOpenChartStudio={() =>
                                          handleOpenChartStudio({
                                            title: tx(
                                              "业务查询图表",
                                              "SQL Result Chart"
                                            ),
                                            dataSource: {
                                              kind: "SQL",
                                              sql: (
                                                resultExecutedSql || sqlText
                                              ).trim(),
                                            },
                                            columns: resultColumns,
                                            rows: resultRows,
                                            suggestedKind:
                                              resultRows.length <= 1 &&
                                              resultColumns.length <= 2
                                                ? "KPI_CARD"
                                                : "BAR_CHART",
                                          })
                                        }
                                        onPinToDashboard={() =>
                                          setPinDraft({
                                            name: tx(
                                              "业务查询图表",
                                              "SQL Result Chart"
                                            ),
                                            widgetKind:
                                              resultRows.length <= 1 &&
                                              resultColumns.length <= 2
                                                ? "KPI_CARD"
                                                : "BAR_CHART",
                                            dataSource: {
                                              kind: "SQL",
                                              sql: (
                                                resultExecutedSql || sqlText
                                              ).trim(),
                                            },
                                            encoding: {},
                                            options: {},
                                          })
                                        }
                                      />
                                    ),
                                  },
                                  {
                                    id: "chart",
                                    defaultSize: 42,
                                    minSize: 25,
                                    collapsible: true,
                                    className: "pl-1",
                                    children: (
                                      <ChartPanel
                                        columns={resultColumns}
                                        rows={resultRows}
                                      />
                                    ),
                                  },
                                ]}
                              />
                            ),
                          },
                        ]}
                      />
                    )}

                    {activeTab === "axql" && (
                      <div
                        className="flex flex-1 min-h-0 flex-col gap-2.5 h-full"
                        data-testid="analytics-axql-workbench"
                      >
                        <Card className="p-2.5 space-y-2 shrink-0">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <Button
                                type="button"
                                variant="primary"
                                onClick={() => void handleRunAxql()}
                                disabled={axqlRunning || !axqlText.trim()}
                                data-testid="axql-run-btn"
                              >
                                <Play className="h-3.5 w-3.5 fill-current" />
                                {axqlRunning
                                  ? tx("运行中…", "Running…")
                                  : tx("运行", "Run")}
                              </Button>
                              <Button
                                type="button"
                                variant="outline"
                                onClick={() => void handleCompileAxql()}
                                disabled={axqlCompiling || !axqlText.trim()}
                                data-testid="axql-compile-btn"
                              >
                                <FileSearch className="h-3.5 w-3.5" />
                                {axqlCompiling
                                  ? tx("编译中…", "Compiling…")
                                  : tx("编译计划", "Compile")}
                              </Button>

                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                data-testid="axql-snippet-view-btn"
                                onClick={() => {
                                  const firstView =
                                    savedQueries[0]?.name || "expiring_equipment";
                                  const safeSlug = firstView
                                    .toLowerCase()
                                    .replace(/[^a-z0-9_]/g, "_");
                                  setAxqlText(
                                    `SELECT v.*\nFROM VIEW(${safeSlug || "expiring_equipment"}, cutoff_date = $cutoff) AS v\nLIMIT 50`
                                  );
                                }}
                              >
                                {tx("参数视图模板", "FROM VIEW")}
                              </Button>

                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                data-testid="axql-snippet-graph-btn"
                                onClick={() => {
                                  setAxqlText(
                                    "SELECT GRAPH\nFROM MATCH (s:Supplier)-[e:SUPPLIES]->(f:Factory)\nLIMIT 100"
                                  );
                                }}
                              >
                                {tx("拓扑匹配模板", "SELECT GRAPH")}
                              </Button>

                              <FederatedFacetBadge plan={axqlPlan} />
                            </div>

                            <div className="flex items-center gap-2">
                              <Input
                                value={axqlSubgraph}
                                onChange={(e) => setAxqlSubgraph(e.target.value)}
                                placeholder="main"
                                aria-label={tx("子图标识", "Subgraph")}
                                data-testid="axql-subgraph-input"
                                className="h-8 w-28 font-mono-tech text-xs"
                              />
                              <SegmentedControl<AxqlResultViewMode>
                                value={axqlViewMode}
                                onChange={setAxqlViewMode}
                                items={[
                                  {
                                    key: "table",
                                    label: tx("表格", "Table"),
                                    testId: "axql-mode-table",
                                  },
                                  {
                                    key: "graph",
                                    label: tx("拓扑", "Topology"),
                                    testId: "axql-mode-graph",
                                  },
                                  {
                                    key: "split",
                                    label: tx("表格 / 拓扑", "Split"),
                                    testId: "axql-mode-split",
                                  },
                                ]}
                              />
                            </div>
                          </div>

                          <Textarea
                            rows={4}
                            value={axqlText}
                            onChange={(e) => setAxqlText(e.target.value)}
                            data-testid="axql-editor-textarea"
                            placeholder="SELECT GRAPH FROM MATCH (a)-[r]->(b) LIMIT 100"
                            className="font-mono-tech text-xs"
                          />

                          {axqlParamNames.length > 0 && (
                            <div
                              className="flex flex-wrap items-center gap-2 pt-0.5"
                              data-testid="axql-params-bar"
                            >
                              {axqlParamNames.map((pName) => (
                                <div
                                  key={pName}
                                  className="inline-flex items-center gap-1.5 text-xs"
                                >
                                  <span className="font-mono-tech text-muted-foreground">
                                    ${pName}:
                                  </span>
                                  <Input
                                    value={axqlParams[pName] ?? ""}
                                    onChange={(e) =>
                                      setAxqlParams((prev) => ({
                                        ...prev,
                                        [pName]: e.target.value,
                                      }))
                                    }
                                    placeholder="2026-06-01"
                                    data-testid={`axql-param-${pName}`}
                                    className="h-7 w-32 font-mono-tech text-xs"
                                  />
                                </div>
                              ))}
                            </div>
                          )}

                          {axqlPlan?.compiled_sql && (
                            <pre
                              data-testid="axql-compiled-sql"
                              className="max-h-24 overflow-auto rounded border border-border bg-muted/35 px-2.5 py-1.5 font-mono-tech text-[11px] text-muted-foreground"
                            >
                              {axqlPlan.compiled_sql}
                            </pre>
                          )}

                          {axqlError && (
                            <div
                              data-testid="axql-error-banner"
                              className="rounded border border-red-500/35 bg-red-500/10 px-2.5 py-1.5 text-xs text-red-600 dark:text-red-400"
                            >
                              {axqlError}
                            </div>
                          )}
                        </Card>

                        <div className="flex-1 min-h-[280px] flex flex-col gap-2">
                          {(axqlViewMode === "graph" ||
                            axqlViewMode === "split") && (
                            <TemporalWindowSlider
                              subgraph={axqlSubgraph}
                              compact
                              onHighlightNodes={(entries) => {
                                setAxqlTemporalHighlightIds(
                                  new Set(
                                    entries
                                      .filter((e) => (e.score ?? 0) > 0)
                                      .slice(0, 12)
                                      .map((e) => e.node_id)
                                  )
                                );
                              }}
                            />
                          )}
                          <div className="flex-1 min-h-[240px]">
                            {axqlViewMode === "table" ? (
                              <ResultGrid
                                columns={axqlColumns}
                                rows={axqlRows}
                                rowCount={axqlRowCount}
                                truncated={false}
                                durationMs={axqlDurationMs}
                                sql={axqlPlan?.compiled_sql ?? axqlText}
                              />
                            ) : axqlViewMode === "graph" ? (
                              <Suspense
                                fallback={
                                  <div className="h-full min-h-[240px] rounded-md border border-border bg-muted/20 animate-pulse" />
                                }
                              >
                                <LazyAxqlGraphSurface
                                  graph={axqlGraph}
                                  highlightedNodeIds={axqlTemporalHighlightIds}
                                />
                              </Suspense>
                            ) : (
                              <div className="grid grid-cols-1 xl:grid-cols-12 gap-2.5 h-full">
                                <div className="xl:col-span-6 min-h-[240px]">
                                  <ResultGrid
                                    columns={axqlColumns}
                                    rows={axqlRows}
                                    rowCount={axqlRowCount}
                                    truncated={false}
                                    durationMs={axqlDurationMs}
                                    sql={axqlPlan?.compiled_sql ?? axqlText}
                                  />
                                </div>
                                <div className="xl:col-span-6 min-h-[240px]">
                                  <Suspense
                                    fallback={
                                      <div className="h-full min-h-[240px] rounded-md border border-border bg-muted/20 animate-pulse" />
                                    }
                                  >
                                    <LazyAxqlGraphSurface
                                      graph={axqlGraph}
                                      highlightedNodeIds={axqlTemporalHighlightIds}
                                    />
                                  </Suspense>
                                </div>
                              </div>
                            )}
                          </div>
                        </div>
                      </div>
                    )}

                    {activeTab === "chart" && (
                      <ChartStudioPanel
                        catalog={catalog}
                        metrics={metrics}
                        savedQueries={savedQueries}
                        seed={chartStudioSeed}
                      />
                    )}

                    {activeTab === "pivot" && (
                      <PivotBuilder
                        catalog={catalog}
                        selectedDataset={selectedPivotDataset}
                        onSelectDataset={setSelectedPivotDataset}
                        onSavePivotQuery={handleSavePivotQuery}
                      />
                    )}

                    {activeTab === "forecast" && (
                      <ForecastPanel catalog={catalog} />
                    )}

                    {activeTab === "transform" && (
                      <TransformWizard
                        catalog={catalog}
                        initialDatasetId={searchParams.get("dataset")}
                        onMaterialized={loadCatalog}
                      />
                    )}
                  </div>
                ),
              },
            ]}
          />
          )}
        </div>
      )}

      <PinToDashboardModal
        open={Boolean(pinDraft)}
        draft={pinDraft}
        onClose={() => setPinDraft(null)}
      />
    </div>
  );
}
