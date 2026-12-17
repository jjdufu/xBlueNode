import { useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router";
import {
  CheckSquare,
  ExternalLink,
  GitBranchPlus,
  Play,
  RefreshCw,
} from "lucide-react";
import {
  analyticsApi,
  type CatalogDatasetNode,
} from "@/lib/api/analytics";
import {
  axsimApi,
  type CausalDiscoverResponse,
} from "@/lib/api/axsim";
import type { CausalRunKind } from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  Modal,
  NumberInput,
  Select,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import {
  CAUSAL_DISCOVERY_KINDS,
  translateV7SimFlowEnum,
} from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";

export interface CausalDiscoveryModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly subgraphSlug?: string;
}

type DiscoveryAlgo = Extract<
  CausalRunKind,
  "DISCOVERY_PCMCI" | "DISCOVERY_LPCMCI"
>;

function isNumericDataType(dt: string): boolean {
  const upper = dt.toUpperCase();
  return upper === "INT64" || upper === "FLOAT64" || upper === "DECIMAL";
}

function isTimeDataType(dt: string, colName: string): boolean {
  const upper = dt.toUpperCase();
  if (upper === "TIMESTAMP" || upper === "DATE") return true;
  const lower = colName.toLowerCase();
  return (
    lower === "ts" ||
    lower === "ds" ||
    lower === "timestamp" ||
    lower === "time" ||
    lower === "date" ||
    lower.endsWith("_at") ||
    lower.endsWith("_time")
  );
}

export function CausalDiscoveryModal({
  open,
  onClose,
  subgraphSlug = "main",
}: CausalDiscoveryModalProps) {
  const { tx, locale, tEnum, fmtNum } = useI18n();
  const { can } = usePrincipal();
  const canDiscover = can("STUDIO_EDIT") || can("SIM_RUN");

  const [datasets, setDatasets] = useState<CatalogDatasetNode[]>([]);
  const [catalogLoading, setCatalogLoading] = useState(false);

  const [selectedTable, setSelectedTable] = useState<string>("");
  const [timeCol, setTimeCol] = useState<string>("ts");
  const [selectedVars, setSelectedVars] = useState<string[]>([]);
  const [manualVarsText, setManualVarsText] = useState<string>("");
  const [algo, setAlgo] = useState<DiscoveryAlgo>("DISCOVERY_PCMCI");
  const [tauMax, setTauMax] = useState<number>(3);
  const [fdrAlpha, setFdrAlpha] = useState<number>(0.05);

  const [running, setRunning] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [result, setResult] = useState<CausalDiscoverResponse | null>(null);
  const [checkedEdgeKeys, setCheckedEdgeKeys] = useState<string[]>([]);

  const applyDatasetDefaults = useCallback((ds: CatalogDatasetNode | null) => {
    if (!ds) return;
    setSelectedTable(ds.lake_table);
    const cols = Array.isArray(ds.columns) ? ds.columns : [];
    const guessedTime =
      cols.find((c) => isTimeDataType(c.data_type, c.column_name))
        ?.column_name ??
      cols[0]?.column_name ??
      "ts";
    setTimeCol(guessedTime);
    const numericCols = cols
      .filter(
        (c) => c.column_name !== guessedTime && isNumericDataType(c.data_type)
      )
      .map((c) => c.column_name);
    const fallbackCols =
      numericCols.length >= 2
        ? numericCols
        : cols
            .filter((c) => c.column_name !== guessedTime)
            .map((c) => c.column_name);
    setSelectedVars(fallbackCols.slice(0, 8));
  }, []);

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      const cat = await analyticsApi.getCatalog();
      const list = Array.isArray(cat?.datasets) ? cat.datasets : [];
      setDatasets(list);
      if (list.length > 0) {
        setSelectedTable((prev) => {
          const existing = list.find((d) => d.lake_table === prev);
          if (existing) return existing.lake_table;
          applyDatasetDefaults(list[0]);
          return list[0].lake_table;
        });
      }
    } catch {
      // Allow manual table input if catalog fails
    } finally {
      setCatalogLoading(false);
    }
  }, [applyDatasetDefaults]);

  useEffect(() => {
    if (!open) return;
    setErrorMsg(null);
    void loadCatalog();
  }, [loadCatalog, open]);

  const activeDataset = useMemo(
    () => datasets.find((d) => d.lake_table === selectedTable) ?? null,
    [datasets, selectedTable]
  );

  const availableColumns = useMemo(
    () => (Array.isArray(activeDataset?.columns) ? activeDataset.columns : []),
    [activeDataset]
  );

  const handleSelectTable = (lakeTable: string) => {
    setSelectedTable(lakeTable);
    const ds = datasets.find((d) => d.lake_table === lakeTable) ?? null;
    if (ds) {
      applyDatasetDefaults(ds);
    }
  };

  const toggleVarCol = (colName: string) => {
    setSelectedVars((prev) =>
      prev.includes(colName)
        ? prev.filter((c) => c !== colName)
        : [...prev, colName]
    );
  };

  const handleRunDiscover = async () => {
    if (!canDiscover) return;
    const cleanTable = selectedTable.trim();
    const cleanTime = timeCol.trim();
    const effectiveVars =
      availableColumns.length > 0
        ? selectedVars.filter((c) => c !== cleanTime)
        : manualVarsText
            .split(",")
            .map((s) => s.trim())
            .filter((s) => s.length > 0 && s !== cleanTime);

    if (!cleanTable) {
      setErrorMsg(tx("请选择或填写湖表名称", "Lake table is required"));
      return;
    }
    if (!cleanTime) {
      setErrorMsg(tx("请指定时间列", "Time column is required"));
      return;
    }
    if (effectiveVars.length < 2) {
      setErrorMsg(
        tx("请至少选择两个指标列", "Select at least two metric columns")
      );
      return;
    }

    setRunning(true);
    setErrorMsg(null);
    try {
      const resp = await axsimApi.causalDiscover({
        subgraph_slug: subgraphSlug,
        lake_table: cleanTable,
        time_col: cleanTime,
        variable_cols: effectiveVars,
        run_kind: algo,
        tau_min: 1,
        tau_max: Math.max(1, Math.min(20, Math.trunc(tauMax))),
        fdr_alpha: Math.max(0.001, Math.min(0.5, fdrAlpha)),
      });
      setResult(resp);
      setCheckedEdgeKeys(
        (resp.edges ?? []).map(
          (e, i) => `${e.src_metric}->${e.dst_metric}:${e.lag_steps}:${i}`
        )
      );
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  const toggleEdgeKey = (key: string) => {
    setCheckedEdgeKeys((prev) =>
      prev.includes(key) ? prev.filter((k) => k !== key) : [...prev, key]
    );
  };

  const draftUrl = result?.proposed_draft_id
    ? `/studio?draft=${encodeURIComponent(result.proposed_draft_id)}&subgraph=${encodeURIComponent(subgraphSlug)}`
    : null;

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-3xl"
      testId="axsim-causal-discovery-modal"
      closeTestId="axsim-causal-discovery-close"
      title={
        <>
          <GitBranchPlus className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("时序因果关系发现", "Temporal Causal Discovery")}</span>
        </>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          {draftUrl && (
            <Link
              to={draftUrl}
              onClick={onClose}
              data-testid="axsim-causal-discovery-open-draft"
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-xblue/45 bg-xblue-soft px-3 text-xs font-medium text-xblue hover:bg-xblue-soft-hover transition-colors"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              {tx("查看草稿", "Open Draft")}
            </Link>
          )}
          <Button
            type="button"
            disabled={!canDiscover || running}
            onClick={() => void handleRunDiscover()}
            data-testid="axsim-causal-discovery-run"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("发现中…", "Discovering…") : tx("执行发现", "Discover")}
          </Button>
        </>
      }
    >
      <div className="space-y-4">
        {errorMsg && (
          <div
            data-testid="axsim-causal-discovery-error"
            className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]"
          >
            {errorMsg}
          </div>
        )}

        {/* Table & Algorithm Config */}
        <Card className="p-3.5 space-y-3">
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div className="space-y-1">
              <div className="flex items-center justify-between">
                <label className="text-[11px] font-medium text-muted-foreground">
                  {tx("数据湖表", "Lake Table")}
                </label>
                <button
                  type="button"
                  onClick={() => void loadCatalog()}
                  disabled={catalogLoading}
                  className="inline-flex items-center gap-1 text-[10px] text-xblue hover:underline cursor-pointer"
                >
                  <RefreshCw
                    className={`h-2.5 w-2.5 ${catalogLoading ? "animate-spin" : ""}`}
                  />
                  {tx("刷新目录", "Refresh")}
                </button>
              </div>
              {datasets.length > 0 ? (
                <Select
                  value={selectedTable}
                  onChange={(e) => handleSelectTable(e.target.value)}
                  className="w-full"
                  data-testid="axsim-causal-discovery-table"
                >
                  {datasets.map((ds) => (
                    <option key={ds.id} value={ds.lake_table}>
                      {ds.display_name || ds.name} ({ds.lake_table})
                    </option>
                  ))}
                </Select>
              ) : (
                <Input
                  value={selectedTable}
                  onChange={(e) => setSelectedTable(e.target.value)}
                  placeholder="supply_metrics_ts"
                  className="font-mono-tech"
                  data-testid="axsim-causal-discovery-table"
                />
              )}
            </div>

            <div className="space-y-1">
              <label className="text-[11px] font-medium text-muted-foreground">
                {tx("时间列", "Time Column")}
              </label>
              {availableColumns.length > 0 ? (
                <Select
                  value={timeCol}
                  onChange={(e) => setTimeCol(e.target.value)}
                  className="w-full font-mono-tech"
                  data-testid="axsim-causal-discovery-time-col"
                >
                  {availableColumns.map((col) => (
                    <option key={col.column_name} value={col.column_name}>
                      {col.column_name} ({tEnum(col.data_type)})
                    </option>
                  ))}
                </Select>
              ) : (
                <Input
                  value={timeCol}
                  onChange={(e) => setTimeCol(e.target.value)}
                  placeholder="ts"
                  className="font-mono-tech"
                  data-testid="axsim-causal-discovery-time-col"
                />
              )}
            </div>
          </div>

          {/* Multi-select Metric Columns */}
          <div className="space-y-1.5" data-testid="axsim-causal-discovery-vars">
            <div className="flex items-center justify-between">
              <label className="text-[11px] font-medium text-muted-foreground">
                {tx("指标列", "Metric Columns")} (
                {availableColumns.length > 0
                  ? selectedVars.length
                  : manualVarsText
                      .split(",")
                      .filter((s) => s.trim().length > 0).length}
                )
              </label>
              {availableColumns.length > 0 && (
                <div className="flex items-center gap-2 text-[11px]">
                  <button
                    type="button"
                    onClick={() =>
                      setSelectedVars(
                        availableColumns
                          .filter((c) => c.column_name !== timeCol)
                          .map((c) => c.column_name)
                      )
                    }
                    className="text-xblue hover:underline cursor-pointer"
                  >
                    {tx("全选", "Select All")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setSelectedVars([])}
                    className="text-muted-foreground hover:underline cursor-pointer"
                  >
                    {tx("清空", "Clear")}
                  </button>
                </div>
              )}
            </div>

            {availableColumns.length > 0 ? (
              <div className="flex flex-wrap gap-1.5 max-h-28 overflow-y-auto rounded-md border border-border-subtle bg-muted/15 p-2">
                {availableColumns
                  .filter((c) => c.column_name !== timeCol)
                  .map((col) => {
                    const checked = selectedVars.includes(col.column_name);
                    return (
                      <label
                        key={col.column_name}
                        className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-1 text-[11px] font-mono-tech cursor-pointer transition-colors ${
                          checked
                            ? "border-xblue bg-xblue-soft text-xblue"
                            : "border-border bg-background text-muted-foreground hover:text-foreground"
                        }`}
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() => toggleVarCol(col.column_name)}
                          className="accent-[#2563eb]"
                        />
                        <span>{col.column_name}</span>
                      </label>
                    );
                  })}
              </div>
            ) : (
              <Input
                value={manualVarsText}
                onChange={(e) => setManualVarsText(e.target.value)}
                placeholder="demand, inventory, output, lead_time"
                className="font-mono-tech"
              />
            )}
          </div>

          {/* Algorithm, Max Lag, FDR Alpha */}
          <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("发现算法", "Algorithm")}
              </label>
              <Select
                value={algo}
                onChange={(e) => setAlgo(e.target.value as DiscoveryAlgo)}
                className="w-full"
                data-testid="axsim-causal-discovery-algo"
              >
                {CAUSAL_DISCOVERY_KINDS.map((kind) => (
                  <option key={kind} value={kind}>
                    {translateV7SimFlowEnum(kind, locale)}
                  </option>
                ))}
              </Select>
            </div>

            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("最大滞后步数", "Max Lag Steps")}
              </label>
              <NumberInput
                value={tauMax}
                min={1}
                max={20}
                step={1}
                onChange={(n) => setTauMax(Math.trunc(n))}
                data-testid="axsim-causal-discovery-tau-max"
              />
            </div>

            <div className="space-y-1">
              <label className="text-[11px] text-muted-foreground">
                {tx("显著性水平 (α)", "Significance (α)")}
              </label>
              <NumberInput
                value={fdrAlpha}
                min={0.001}
                max={0.5}
                step={0.01}
                onChange={setFdrAlpha}
                data-testid="axsim-causal-discovery-alpha"
              />
            </div>
          </div>
        </Card>

        {/* Discovered Edges Table */}
        <div className="space-y-2" data-testid="axsim-causal-discovery-edges">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2 text-xs font-semibold">
              <CheckSquare className="h-3.5 w-3.5 text-xblue" />
              <span>{tx("候选滞后关系边", "Candidate Lagged Edges")}</span>
              {result && (
                <>
                  <Badge variant="outline">
                    {tx(
                      `已选 ${checkedEdgeKeys.length}/${result.edges.length}`,
                      `Selected ${checkedEdgeKeys.length}/${result.edges.length}`
                    )}
                  </Badge>
                  <Badge variant="neutral">
                    {tx(
                      `${fmtNum(result.sample_count, 0)} 样本`,
                      `${fmtNum(result.sample_count, 0)} samples`
                    )}
                  </Badge>
                  <span className="font-mono-tech text-[11px] font-normal text-muted-foreground">
                    {fmtNum(result.duration_ms, 0)} ms
                  </span>
                </>
              )}
            </div>

            {result?.proposed_draft_id && (
              <div className="flex items-center gap-2">
                <Badge
                  variant="xblue"
                  className="font-mono-tech"
                  data-testid="axsim-causal-discovery-draft-id"
                >
                  {tx("草稿", "Draft")}: {result.proposed_draft_id.slice(0, 8)}
                </Badge>
              </div>
            )}
          </div>

          {!result ? (
            <EmptyState
              title={tx(
                "配置指标列与滞后步数后执行发现",
                "Configure columns and max lag to discover causal edges"
              )}
            />
          ) : result.edges.length === 0 ? (
            <EmptyState
              title={tx(
                "当前显著性阈值下未检出候选滞后关系",
                "No lagged causal edges found at this significance level"
              )}
            />
          ) : (
            <div className="overflow-x-auto rounded-md border border-border-subtle">
              <table className="w-full text-left text-[11px]">
                <thead className="bg-muted/40 text-muted-foreground border-b border-border-subtle">
                  <tr>
                    <th className="px-2.5 py-1.5 w-8">
                      <input
                        type="checkbox"
                        checked={
                          checkedEdgeKeys.length === result.edges.length &&
                          result.edges.length > 0
                        }
                        onChange={(e) => {
                          if (e.target.checked) {
                            setCheckedEdgeKeys(
                              result.edges.map(
                                (edge, idx) =>
                                  `${edge.src_metric}->${edge.dst_metric}:${edge.lag_steps}:${idx}`
                              )
                            );
                          } else {
                            setCheckedEdgeKeys([]);
                          }
                        }}
                        aria-label={tx("全选关系边", "Select all edges")}
                        className="accent-[#2563eb]"
                      />
                    </th>
                    <th className="px-2.5 py-1.5 font-medium">
                      {tx("源指标 → 目标指标", "Source → Target")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("滞后步", "Lag")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("强度系数", "Coeff.")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("显著性 p 值", "p-value")}
                    </th>
                    <th className="px-2.5 py-1.5 font-medium text-right">
                      {tx("状态", "Maturity")}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border-subtle">
                  {result.edges.map((edge, idx) => {
                    const key = `${edge.src_metric}->${edge.dst_metric}:${edge.lag_steps}:${idx}`;
                    const checked = checkedEdgeKeys.includes(key);
                    return (
                      <tr key={key} className="hover:bg-hover-bg">
                        <td className="px-2.5 py-1.5">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleEdgeKey(key)}
                            className="accent-[#2563eb]"
                          />
                        </td>
                        <td className="px-2.5 py-1.5 font-mono-tech font-medium">
                          <span>{edge.src_metric}</span>
                          <span className="mx-1.5 text-muted-foreground">→</span>
                          <span>{edge.dst_metric}</span>
                        </td>
                        <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums">
                          t-{edge.lag_steps}
                        </td>
                        <td
                          className={`px-2.5 py-1.5 text-right font-mono-tech font-semibold tabular-nums ${
                            edge.coefficient >= 0
                              ? "text-xblue"
                              : "text-amber-600 dark:text-amber-400"
                          }`}
                        >
                          {edge.coefficient >= 0 ? "+" : ""}
                          {fmtNum(edge.coefficient, 4)}
                        </td>
                        <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums text-muted-foreground">
                          {edge.p_value.toFixed(4)}
                        </td>
                        <td className="px-2.5 py-1.5 text-right">
                          <Badge variant="warning">
                            {translateV7SimFlowEnum(edge.maturity, locale)}
                          </Badge>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
    </Modal>
  );
}
