import { useEffect, useState } from "react";
import {
  CheckCircle2,
  Code2,
  Play,
  RefreshCw,
  Sparkles,
  Trash2,
  Wand2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  analyticsApi,
  type AnalyticsCatalogResponse,
  type ApplyTransformResponse,
  type TransformDraft,
} from "@/lib/api/analytics";
import { usePrincipal } from "@/lib/permissions";
import type { SyncMode } from "@/lib/api/enums";
import { ResultGrid } from "@/components/analytics/ResultGrid";
import {
  Badge,
  Button,
  Card,
  Input,
  SegmentedControl,
  Select,
  StatusBadge,
  Textarea,
} from "@/components/ui/primitives";

export interface TransformWizardProps {
  catalog: AnalyticsCatalogResponse;
  initialDatasetId?: string | null;
  onMaterialized?: () => Promise<void> | void;
}

type TransformMode = "ai" | "sql";

export function TransformWizard({
  catalog,
  initialDatasetId,
  onMaterialized,
}: TransformWizardProps) {
  const { tx, tEnum, fmtNum } = useI18n();
  const { canAny } = usePrincipal();
  const canTransform = canAny(["DATA_SYNC", "DATA_ADMIN", "STUDIO_EDIT"]);

  const [mode, setMode] = useState<TransformMode>(() =>
    initialDatasetId ? "sql" : "ai"
  );
  const [instruction, setInstruction] = useState("");
  const [directSql, setDirectSql] = useState("");
  const [sourceDatasetIds, setSourceDatasetIds] = useState<string[]>([]);
  const [sourceFilter, setSourceFilter] = useState("");
  const [targetName, setTargetName] = useState("");
  const [syncMode, setSyncMode] = useState<SyncMode>("SNAPSHOT");
  const [cursorColumn, setCursorColumn] = useState("");
  const [primaryKeyText, setPrimaryKeyText] = useState("");
  const [scheduleCron, setScheduleCron] = useState("");

  const [draft, setDraft] = useState<TransformDraft | null>(null);
  const [editedSql, setEditedSql] = useState("");
  const [appliedInfo, setAppliedInfo] =
    useState<ApplyTransformResponse | null>(null);

  const [generating, setGenerating] = useState(false);
  const [updatingSql, setUpdatingSql] = useState(false);
  const [applying, setApplying] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    const datasets = catalog.datasets ?? [];
    if (initialDatasetId) {
      const matched = datasets.find(
        (d) => d.id === initialDatasetId || d.name === initialDatasetId
      );
      if (matched) {
        setSourceDatasetIds([matched.id]);
        setMode("sql");
        setDirectSql((prev) =>
          prev.trim() ? prev : `SELECT * FROM ${matched.name} LIMIT 1000`
        );
        setTargetName((prev) =>
          prev.trim() ? prev : `${matched.name}_clean`.slice(0, 60)
        );
        return;
      }
    }
    const preferred = datasets[0];
    if (sourceDatasetIds.length === 0 && preferred) {
      setSourceDatasetIds([preferred.id]);
    }
  }, [catalog.datasets, initialDatasetId, sourceDatasetIds.length]);

  const firstSelectedDs = (catalog.datasets ?? []).find((d) =>
    sourceDatasetIds.includes(d.id)
  );
  const secondSelectedDs = (catalog.datasets ?? []).find(
    (d) => sourceDatasetIds.includes(d.id) && d.id !== firstSelectedDs?.id
  );

  const applySqlTemplate = (kind: "dedup" | "join" | "trajectory" | "rollup") => {
    const t1 = firstSelectedDs?.name ?? "source_table";
    const t2 = secondSelectedDs?.name ?? "other_table";
    if (kind === "dedup") {
      setDirectSql(
        `WITH ranked AS (\n  SELECT *, ROW_NUMBER() OVER (PARTITION BY vin ORDER BY ts DESC) AS _rn\n  FROM ${t1}\n)\nSELECT * EXCLUDE (_rn) FROM ranked WHERE _rn = 1`
      );
      setInstruction(tx("按主键去重保留最新记录", "Deduplicate by key keeping latest row"));
      setTargetName((prev) => prev.trim() || `${t1}_latest`.slice(0, 60));
    } else if (kind === "join") {
      setDirectSql(
        `SELECT a.*, b.* EXCLUDE (vin)\nFROM ${t1} a\nLEFT JOIN ${t2} b ON a.vin = b.vin`
      );
      setInstruction(tx("多接口宽表关联融合", "Join multiple API tables by key"));
      setTargetName((prev) => prev.trim() || `${t1}_joined`.slice(0, 60));
    } else if (kind === "trajectory") {
      setDirectSql(
        `SELECT\n  vin,\n  MAX(ts) AS last_ts,\n  ARG_MAX(lng, ts) AS last_lng,\n  ARG_MAX(lat, ts) AS last_lat,\n  COUNT(*) AS point_count,\n  json_object(\n    'type', 'LineString',\n    'coordinates', list([lng, lat] ORDER BY ts)\n  )::VARCHAR AS trajectory_geojson\nFROM ${t1}\nWHERE lng IS NOT NULL AND lat IS NOT NULL\nGROUP BY vin\nHAVING COUNT(*) >= 2`
      );
      setInstruction(tx("打点坐标聚合为 GeoJSON 轨迹折线", "Aggregate GPS points into GeoJSON LineString"));
      setTargetName((prev) => prev.trim() || `${t1}_trajectory_geo`.slice(0, 60));
    } else {
      setDirectSql(
        `SELECT\n  api_code,\n  COUNT(*) AS call_count,\n  AVG(latency_ms) AS avg_latency_ms,\n  SUM(cost_fen) / 100.0 AS total_cost_yuan\nFROM ${t1}\nGROUP BY api_code`
      );
      setInstruction(tx("按维度分组汇总指标", "Group and aggregate metrics"));
      setTargetName((prev) => prev.trim() || `${t1}_summary`.slice(0, 60));
    }
  };

  const canSubmit =
    canTransform &&
    !generating &&
    sourceDatasetIds.length > 0 &&
    (mode === "sql" ? directSql.trim().length > 0 : instruction.trim().length > 0);

  const handleGenerateDraft = async () => {
    if (!canSubmit) {
      return;
    }
    const effectiveTargetName = targetName.trim() || "transformed_dataset";
    setGenerating(true);
    setErrorMsg(null);
    setAppliedInfo(null);
    try {
      const pkCols = primaryKeyText
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      const created = await analyticsApi.createTransformDraft({
        instruction:
          instruction.trim() ||
          (mode === "sql" ? "Direct SQL transform" : ""),
        ...(mode === "sql" ? { sql_text: directSql.trim() } : {}),
        source_datasets: sourceDatasetIds,
        target_dataset_name: effectiveTargetName,
        sync_mode: syncMode,
        ...(cursorColumn.trim() ? { cursor_column: cursorColumn.trim() } : {}),
        ...(pkCols.length > 0 ? { primary_key: pkCols } : {}),
        ...(scheduleCron.trim() ? { schedule_cron: scheduleCron.trim() } : {}),
      });
      setDraft(created);
      setEditedSql(created.sql_text);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setGenerating(false);
    }
  };

  const handleUpdateDraftSql = async () => {
    if (!canTransform || !draft || !editedSql.trim()) return;
    setUpdatingSql(true);
    setErrorMsg(null);
    try {
      const updated = await analyticsApi.updateTransformDraft(
        draft.id,
        editedSql.trim()
      );
      setDraft(updated);
      setEditedSql(updated.sql_text);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setUpdatingSql(false);
    }
  };

  const handleApplyDraft = async () => {
    if (!canTransform || !draft) return;
    setApplying(true);
    setErrorMsg(null);
    try {
      const res = await analyticsApi.applyTransformDraft(draft.id);
      setDraft(res.draft);
      setAppliedInfo(res);
      await onMaterialized?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setApplying(false);
    }
  };

  const handleDiscardDraft = async () => {
    if (!canTransform || !draft) return;
    setDiscarding(true);
    setErrorMsg(null);
    try {
      const discarded = await analyticsApi.discardTransformDraft(draft.id);
      setDraft(discarded);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscarding(false);
    }
  };

  const renderDraftStatus = (status: TransformDraft["status"]) => {
    if (status === "APPLIED") {
      return (
        <Badge variant="success" data-testid="transform-draft-status">
          {tx("已物化", "Applied")}
        </Badge>
      );
    }
    if (status === "DISCARDED") {
      return (
        <Badge variant="outline" data-testid="transform-draft-status">
          {tx("已丢弃", "Discarded")}
        </Badge>
      );
    }
    return <StatusBadge status={status} data-testid="transform-draft-status" />;
  };

  return (
    <div className="space-y-3" data-testid="analytics-transform-wizard">
      {/* Step 1: SQL / AI Specification */}
      <Card className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2 text-xs">
          <div className="flex items-center gap-2 font-semibold">
            <Wand2 className="h-3.5 w-3.5 text-xblue" />
            <span>
              {tx("数据加工与派生视图", "Data Preparation & Derived View")}
            </span>
          </div>
          <div className="flex items-center gap-2">
            <SegmentedControl<TransformMode>
              value={mode}
              onChange={(next) => setMode(next)}
              items={[
                {
                  key: "sql",
                  label: tx("SQL / 模板加工（零 AI）", "Direct SQL (No AI)"),
                  icon: <Code2 className="h-3 w-3" />,
                  testId: "transform-mode-sql",
                },
                {
                  key: "ai",
                  label: tx("AI 生成 SQL", "AI Generate SQL"),
                  icon: <Sparkles className="h-3 w-3" />,
                  testId: "transform-mode-ai",
                },
              ]}
            />
            <Badge variant="outline">{tEnum("DERIVED_VIEW")}</Badge>
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-12 gap-3 text-xs">
          <div className="md:col-span-7 space-y-2">
            {mode === "sql" ? (
              <>
                <div className="flex flex-wrap items-center justify-between gap-1.5">
                  <label className="font-medium text-muted-foreground">
                    {tx("DuckDB 加工 SQL（只读 SELECT）", "DuckDB Transform SQL (Read-Only SELECT)")}
                  </label>
                  <div className="flex flex-wrap gap-1">
                    <button
                      type="button"
                      disabled={!canTransform}
                      onClick={() => applySqlTemplate("dedup")}
                      className="rounded border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground hover:border-xblue cursor-pointer"
                      data-testid="transform-tpl-dedup"
                    >
                      {tx("主键去重最新", "Dedup Latest")}
                    </button>
                    <button
                      type="button"
                      disabled={!canTransform}
                      onClick={() => applySqlTemplate("join")}
                      className="rounded border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground hover:border-xblue cursor-pointer"
                      data-testid="transform-tpl-join"
                    >
                      {tx("多表宽表关联", "Multi-Table Join")}
                    </button>
                    <button
                      type="button"
                      disabled={!canTransform}
                      onClick={() => applySqlTemplate("trajectory")}
                      className="rounded border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground hover:border-xblue cursor-pointer"
                      data-testid="transform-tpl-trajectory"
                    >
                      {tx("轨迹折线聚合", "GeoJSON Trajectory")}
                    </button>
                    <button
                      type="button"
                      disabled={!canTransform}
                      onClick={() => applySqlTemplate("rollup")}
                      className="rounded border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground hover:border-xblue cursor-pointer"
                      data-testid="transform-tpl-rollup"
                    >
                      {tx("指标分组汇总", "Group Rollup")}
                    </button>
                  </div>
                </div>
                <Textarea
                  rows={5}
                  value={directSql}
                  disabled={!canTransform}
                  onChange={(e) => setDirectSql(e.target.value)}
                  placeholder="SELECT * FROM your_dataset LIMIT 1000"
                  className="text-xs font-mono-tech"
                  data-testid="transform-direct-sql-input"
                />
                <Input
                  value={instruction}
                  disabled={!canTransform}
                  onChange={(e) => setInstruction(e.target.value)}
                  placeholder={tx(
                    "可选：填写加工备注说明（不调用 AI）",
                    "Optional note describing this transform (no AI invoked)"
                  )}
                  className="h-7 text-xs"
                />
              </>
            ) : (
              <>
                <label className="font-medium text-muted-foreground">
                  {tx("清洗与聚合指令", "Transform Instruction")}
                </label>
                <Textarea
                  rows={3}
                  value={instruction}
                  disabled={!canTransform}
                  onChange={(e) => setInstruction(e.target.value)}
                  placeholder={tx(
                    "筛选已支付订单并按仓库编码汇总笔数与总金额",
                    "Filter paid orders and aggregate order count and total amount by warehouse"
                  )}
                  className="text-xs"
                  data-testid="transform-instruction-input"
                />
              </>
            )}
          </div>

          <div className="md:col-span-5 space-y-2.5">
            <div className="space-y-1.5">
              <div className="flex items-center justify-between gap-2">
                <label className="font-medium text-muted-foreground">
                  {tx("源数据集", "Source Datasets")} (
                  {(catalog.datasets ?? []).length})
                </label>
                {(catalog.datasets ?? []).length > 6 && (
                  <Input
                    value={sourceFilter}
                    onChange={(e) => setSourceFilter(e.target.value)}
                    placeholder={tx("过滤表名…", "Filter tables…")}
                    className="h-6 w-36 px-2 text-[11px] font-mono-tech"
                  />
                )}
              </div>
              <div className="flex flex-wrap gap-1.5 max-h-40 overflow-y-auto rounded border border-border/70 bg-background/40 p-2">
                {(catalog.datasets ?? []).length === 0 ? (
                  <span className="text-[11px] text-muted-foreground">
                    {tx("暂无源数据集", "No source datasets")}
                  </span>
                ) : (
                  (catalog.datasets ?? [])
                    .filter((ds) => {
                      const q = sourceFilter.trim().toLowerCase();
                      if (!q) return true;
                      return (
                        ds.name.toLowerCase().includes(q) ||
                        (ds.display_name ?? "").toLowerCase().includes(q)
                      );
                    })
                    .map((ds) => {
                      const checked = sourceDatasetIds.includes(ds.id);
                      return (
                        <label
                          key={ds.id}
                          className={`inline-flex items-center gap-1.5 rounded border px-2 py-1 font-mono-tech text-[11px] cursor-pointer ${
                            checked
                              ? "border-xblue bg-xblue-soft text-xblue"
                              : "border-border bg-background hover:border-foreground/35"
                          }`}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            disabled={!canTransform}
                            onChange={(e) => {
                              if (e.target.checked) {
                                setSourceDatasetIds((prev) => [...prev, ds.id]);
                              } else {
                                setSourceDatasetIds((prev) =>
                                  prev.filter((id) => id !== ds.id)
                                );
                              }
                            }}
                            className="accent-xblue"
                            data-testid={`transform-source-${ds.name}`}
                          />
                          {ds.name}
                        </label>
                      );
                    })
                )}
              </div>
            </div>

            <div className="rounded border border-border/70 bg-background/40 p-2.5 space-y-2">
              <div className="space-y-1">
                <label className="block font-medium text-muted-foreground">
                  {tx("物化模式（支持增量水位线）", "Materialization Mode")}
                </label>
                <Select
                  value={syncMode}
                  disabled={!canTransform}
                  onChange={(e) => setSyncMode(e.target.value as SyncMode)}
                  className="h-8 w-full font-mono-tech text-[11px]"
                  data-testid="transform-sync-mode"
                >
                  <option value="SNAPSHOT">SNAPSHOT · {tx("全量重建", "Full Rebuild")}</option>
                  <option value="APPEND">APPEND · {tx("水位线增量追加", "Incremental Append")}</option>
                  <option value="UPSERT">UPSERT · {tx("主键增量合并", "Incremental Merge")}</option>
                </Select>
              </div>
              {syncMode !== "SNAPSHOT" && (
                <div className="grid grid-cols-1 gap-2">
                  <Input
                    value={cursorColumn}
                    disabled={!canTransform}
                    onChange={(e) => setCursorColumn(e.target.value)}
                    placeholder={tx("水位线列 (如 pos_time)", "Watermark col (e.g. pos_time)")}
                    className="h-7 font-mono-tech text-[11px]"
                  />
                  {syncMode === "UPSERT" ? (
                    <Input
                      value={primaryKeyText}
                      disabled={!canTransform}
                      onChange={(e) => setPrimaryKeyText(e.target.value)}
                      placeholder={tx("合并主键 (逗号分隔，如 vno)", "Merge keys (comma-separated, e.g. vno)")}
                      className="h-7 font-mono-tech text-[11px]"
                    />
                  ) : (
                    <Input
                      value={scheduleCron}
                      disabled={!canTransform}
                      onChange={(e) => setScheduleCron(e.target.value)}
                      placeholder={tx("可选定时 Cron (如 0 * * * *)", "Optional Cron (e.g. 0 * * * *)")}
                      className="h-7 font-mono-tech text-[11px]"
                    />
                  )}
                </div>
              )}
              {syncMode === "UPSERT" && (
                <Input
                  value={scheduleCron}
                  disabled={!canTransform}
                  onChange={(e) => setScheduleCron(e.target.value)}
                  placeholder={tx("可选定时调度 Cron (如 0 * * * *)", "Optional schedule cron (e.g. 0 * * * *)")}
                  className="h-7 font-mono-tech text-[11px]"
                />
              )}
              {syncMode !== "SNAPSHOT" && (
                <p className="text-[10px] text-muted-foreground">
                  {tx(
                    "增量运行时自动按 cursor_column > 上次水位线 下推过滤；复杂聚合可在 SQL 中使用 {{watermark}} 宏。",
                    "Auto-pushes cursor_column > last_watermark; or embed {{watermark}} inside SQL CTEs."
                  )}
                </p>
              )}
            </div>

            <div className="space-y-1">
              <label className="font-medium text-muted-foreground">
                {tx("目标数据集标识", "Target Dataset Name")}
              </label>
              <div className="flex gap-2">
                <Input
                  value={targetName}
                  disabled={!canTransform}
                  onChange={(e) => setTargetName(e.target.value)}
                  placeholder="dws_derived_summary"
                  className="h-8 text-xs font-mono-tech"
                  data-testid="transform-target-name"
                />
                <Button
                  type="button"
                  variant="primary"
                  disabled={!canSubmit}
                  onClick={() => void handleGenerateDraft()}
                  data-testid="transform-generate-btn"
                >
                  {mode === "sql" ? (
                    <Play className="h-3.5 w-3.5" />
                  ) : (
                    <Sparkles className="h-3.5 w-3.5" />
                  )}
                  {generating
                    ? tx("试跑预览中…", "Running preview…")
                    : mode === "sql"
                      ? tx("校验并试跑预览", "Validate & Preview")
                      : tx("生成草案", "Generate")}
                </Button>
              </div>
            </div>
          </div>
        </div>
      </Card>

      {errorMsg && (
        <Card className="border-red-500/30 bg-red-500/5 p-3 text-xs text-red-600 dark:text-red-400">
          {errorMsg}
        </Card>
      )}

      {/* Step 2 & 3: Draft SQL Edit + Schema Diff + Preview + Apply/Discard */}
      {draft && (
        <Card className="p-4 space-y-3" data-testid="transform-draft-panel">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2 text-xs">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold">
                {tx("变换草案", "Transform Draft")} ·{" "}
                <span className="font-mono-tech">
                  {draft.target_dataset_name}
                </span>
              </span>
              {renderDraftStatus(draft.status)}
              <Badge variant="outline">
                ~{fmtNum(draft.preview.row_count_estimate, 0)}{" "}
                {tx("行", "rows")}
              </Badge>
            </div>

            {draft.status === "DRAFT" && (
              <div className="flex items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!canTransform || updatingSql || !editedSql.trim()}
                  onClick={() => void handleUpdateDraftSql()}
                  data-testid="transform-repreview-btn"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 text-xblue ${
                      updatingSql ? "animate-spin" : ""
                    }`}
                  />
                  {tx("刷新预览", "Refresh")}
                </Button>

                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={!canTransform || discarding}
                  onClick={() => void handleDiscardDraft()}
                  data-testid="transform-discard-btn"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  {tx("丢弃草案", "Discard")}
                </Button>

                <Button
                  type="button"
                  variant="primary"
                  size="sm"
                  disabled={!canTransform || applying}
                  onClick={() => void handleApplyDraft()}
                  data-testid="transform-apply-btn"
                >
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  {applying
                    ? tx("物化中…", "Materializing…")
                    : tx("物化入湖", "Materialize")}
                </Button>
              </div>
            )}
          </div>

          {/* Column Schema Diff */}
          {(draft.preview.added_columns.length > 0 ||
            draft.preview.removed_columns.length > 0) && (
            <div
              className="flex flex-wrap items-center gap-1.5 text-xs"
              data-testid="transform-schema-diff"
            >
              <span className="text-muted-foreground">
                {tx("列变更", "Schema Diff")}:
              </span>
              {draft.preview.added_columns.map((col) => (
                <Badge key={`add-${col}`} variant="xblue">
                  +{col}
                </Badge>
              ))}
              {draft.preview.removed_columns.map((col) => (
                <Badge key={`rem-${col}`} variant="outline">
                  -{col}
                </Badge>
              ))}
            </div>
          )}

          {/* Editable SQL */}
          <div className="space-y-1">
            <label className="text-xs text-muted-foreground">
              {tx("变换查询语句", "Transform SQL")}
            </label>
            <Textarea
              rows={3}
              value={editedSql}
              disabled={draft.status !== "DRAFT" || !canTransform}
              onChange={(e) => setEditedSql(e.target.value)}
              className="font-mono-tech text-xs"
              data-testid="transform-sql-textarea"
            />
          </div>

          {appliedInfo && (
            <div
              className="rounded border border-xblue/35 bg-xblue-soft/40 p-2.5 text-xs"
              data-testid="transform-applied-banner"
            >
              {tx("已创建派生数据集 ", "Materialized dataset ")}
              <strong className="font-mono-tech">
                {appliedInfo.dataset.name}
              </strong>{" "}
              ({appliedInfo.job_id.slice(0, 8)})
            </div>
          )}

          {/* Preview Grid */}
          <ResultGrid
            columns={draft.preview.columns}
            rows={draft.preview.rows}
            rowCount={draft.preview.rows.length}
            maxHeight={240}
            testId="transform-preview-grid"
          />
        </Card>
      )}
    </div>
  );
}
