import { useState } from "react";
import { AlertTriangle, Plus, Trash2 } from "lucide-react";
import type { FlowNodeDef } from "@/lib/api/axflow";
import type {
  CausalRunKind,
  ErMode,
  FlowOperator,
  ForecastModelKind,
  ForecastReconciliation,
  OptimizeSolverKind,
} from "@/lib/api/enums";
import type { CausalDagEdge, OptimizeDirection } from "@/lib/api/axsim";
import {
  Badge,
  Button,
  Input,
  NumberInput,
  Select,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import {
  FORECAST_MODEL_KINDS,
  FORECAST_RECONCILIATIONS,
  OPTIMIZE_DIRECTIONS,
  OPTIMIZE_SOLVER_KINDS,
  SCIENCE_FLOW_OPERATORS,
  type ScienceFlowOperator,
  translateV7SimFlowEnum,
} from "@/i18n/v7SimFlow";

const CAUSAL_RCA_RUN_KINDS: readonly CausalRunKind[] = [
  "RCA_ANOMALY",
  "RCA_DISTRIBUTION_SHIFT",
  "DISCOVERY_PCMCI",
  "DISCOVERY_LPCMCI",
  "INFLUENCE_MEU",
];

const ER_MODES: readonly ErMode[] = ["DEDUPE", "LINK"];

export function isScienceFlowOperator(
  kind: FlowOperator
): kind is ScienceFlowOperator {
  return (SCIENCE_FLOW_OPERATORS as readonly string[]).includes(kind);
}

export interface ScienceOperatorConfigSectionProps {
  readonly node: FlowNodeDef;
  readonly canEdit: boolean;
  readonly onUpdateField: (key: string, val: unknown) => void;
  readonly onFocusField: (key: string) => void;
}

function readString(cfg: Record<string, unknown>, key: string, fallback = ""): string {
  const val = cfg[key];
  return typeof val === "string" ? val : fallback;
}

function readNumber(cfg: Record<string, unknown>, key: string, fallback: number): number {
  const val = cfg[key];
  return typeof val === "number" && Number.isFinite(val) ? val : fallback;
}

function readPlainObject(val: unknown): Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val)
    ? (val as Record<string, unknown>)
    : {};
}

function readStringArray(val: unknown): string[] {
  if (!Array.isArray(val)) return [];
  return val.filter((item): item is string => typeof item === "string");
}

function readDagEdges(val: unknown): CausalDagEdge[] {
  if (!Array.isArray(val)) return [];
  const out: CausalDagEdge[] = [];
  for (const item of val) {
    if (typeof item === "object" && item !== null && !Array.isArray(item)) {
      const rec = item as Record<string, unknown>;
      if (typeof rec.src === "string" && typeof rec.dst === "string") {
        out.push({ src: rec.src, dst: rec.dst });
      }
    }
  }
  return out;
}

export function ScienceOperatorConfigSection({
  node,
  canEdit,
  onUpdateField,
  onFocusField,
}: ScienceOperatorConfigSectionProps) {
  const { tx, locale } = useI18n();
  const cfg = node.config;

  // Local JSON text drafts for structured object/array fields (reset only when selected node changes)
  const nodeKey = `${node.id}:${node.kind}`;
  const [syncedKey, setSyncedKey] = useState<string>("");
  const [specDraft, setSpecDraft] = useState("{}");
  const [specError, setSpecError] = useState<string | null>(null);
  const [dagDraft, setDagDraft] = useState("[]");
  const [dagError, setDagError] = useState<string | null>(null);
  const [newEdgeSrc, setNewEdgeSrc] = useState("");
  const [newEdgeDst, setNewEdgeDst] = useState("");
  const [comparisonsDraft, setComparisonsDraft] = useState("[]");
  const [comparisonsError, setComparisonsError] = useState<string | null>(null);
  const [startValsDraft, setStartValsDraft] = useState("{}");
  const [startValsError, setStartValsError] = useState<string | null>(null);

  if (syncedKey !== nodeKey) {
    setSyncedKey(nodeKey);
    setSpecDraft(JSON.stringify(readPlainObject(node.config.spec), null, 2));
    setSpecError(null);
    setDagDraft(JSON.stringify(readDagEdges(node.config.dag_edges), null, 2));
    setDagError(null);
    setComparisonsDraft(
      JSON.stringify(
        Array.isArray(node.config.comparisons) ? node.config.comparisons : [],
        null,
        2
      )
    );
    setComparisonsError(null);
    setStartValsDraft(
      JSON.stringify(readPlainObject(node.config.start_values), null, 2)
    );
    setStartValsError(null);
  }

  if (node.kind === "OPTIMIZE_SOLVE") {
    const solverKind = readString(cfg, "solver_kind", "ORTOOLS_CPSAT");
    const specObj = readPlainObject(cfg.spec);
    const objSpec = readPlainObject(specObj.objective);
    const objMetric = typeof objSpec.metric_key === "string" ? objSpec.metric_key : "";
    const objDirection: OptimizeDirection =
      objSpec.direction === "MINIMIZE" ? "MINIMIZE" : "MAXIMIZE";
    const specName = typeof specObj.name === "string" ? specObj.name : "";

    const patchSpec = (patch: Record<string, unknown>) => {
      const next = { ...specObj, ...patch };
      setSpecDraft(JSON.stringify(next, null, 2));
      setSpecError(null);
      onUpdateField("spec", next);
    };

    return (
      <div
        className="space-y-2.5"
        data-testid="axflow-science-config-OPTIMIZE_SOLVE"
      >
        <div>
          <label className="block font-medium mb-1">
            {tx("沙盘标识", "Sandbox ID")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-sandbox_id"
            value={readString(cfg, "sandbox_id")}
            disabled={!canEdit}
            onFocus={() => onFocusField("sandbox_id")}
            onChange={(e) => onUpdateField("sandbox_id", e.target.value)}
            placeholder="00000000-0000-0000-0000-000000000000"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("求解策略", "Solver Strategy")}
          </label>
          <Select
            data-testid="config-field-solver_kind"
            value={solverKind}
            disabled={!canEdit}
            onChange={(e) =>
              onUpdateField("solver_kind", e.target.value as OptimizeSolverKind)
            }
            className="h-8 w-full"
          >
            {OPTIMIZE_SOLVER_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {translateV7SimFlowEnum(kind, locale)}
              </option>
            ))}
          </Select>
        </div>

        <div className="rounded-md border border-border-subtle bg-muted/20 p-2.5 space-y-2">
          <div className="text-[11px] font-medium text-muted-foreground">
            {tx("快速目标配置", "Quick Objective")}
          </div>
          <div className="grid grid-cols-1 gap-2">
            <div>
              <label className="block text-[10px] text-muted-foreground mb-0.5">
                {tx("方案名称", "Plan Name")}
              </label>
              <Input
                value={specName}
                disabled={!canEdit}
                onChange={(e) => patchSpec({ name: e.target.value })}
                placeholder="flow-optimization"
                className="h-7 font-mono-tech text-xs"
              />
            </div>
            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="block text-[10px] text-muted-foreground mb-0.5">
                  {tx("目标指标", "Metric Key")}
                </label>
                <Input
                  value={objMetric}
                  disabled={!canEdit}
                  onChange={(e) =>
                    patchSpec({
                      objective: {
                        ...objSpec,
                        metric_key: e.target.value,
                        direction: objDirection,
                      },
                    })
                  }
                  placeholder="output"
                  className="h-7 font-mono-tech text-xs"
                />
              </div>
              <div>
                <label className="block text-[10px] text-muted-foreground mb-0.5">
                  {tx("优化方向", "Direction")}
                </label>
                <Select
                  value={objDirection}
                  disabled={!canEdit}
                  onChange={(e) =>
                    patchSpec({
                      objective: {
                        ...objSpec,
                        metric_key: objMetric || "output",
                        direction: e.target.value as OptimizeDirection,
                      },
                    })
                  }
                  className="h-7 w-full"
                >
                  {OPTIMIZE_DIRECTIONS.map((dir) => (
                    <option key={dir} value={dir}>
                      {translateV7SimFlowEnum(dir, locale)}
                    </option>
                  ))}
                </Select>
              </div>
            </div>
          </div>
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("完整求解规格 (JSON)", "Solver Spec (JSON)")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Textarea
            data-testid="config-field-spec"
            rows={5}
            value={specDraft}
            disabled={!canEdit}
            onChange={(e) => {
              const txt = e.target.value;
              setSpecDraft(txt);
              try {
                const parsed: unknown = JSON.parse(txt);
                if (
                  typeof parsed === "object" &&
                  parsed !== null &&
                  !Array.isArray(parsed)
                ) {
                  setSpecError(null);
                  onUpdateField("spec", parsed);
                } else {
                  setSpecError(tx("须为 JSON 对象", "Must be a JSON object"));
                }
              } catch {
                setSpecError(tx("JSON 语法错误", "Invalid JSON"));
              }
            }}
            className="font-mono-tech text-xs"
          />
          {specError && (
            <div className="text-[10px] text-[var(--status-err-fg)] mt-0.5">
              {specError}
            </div>
          )}
        </div>
      </div>
    );
  }

  if (node.kind === "CAUSAL_RCA") {
    const runKind = readString(cfg, "run_kind", "RCA_ANOMALY");
    const edges = readDagEdges(cfg.dag_edges);

    const setEdges = (next: CausalDagEdge[]) => {
      setDagDraft(JSON.stringify(next, null, 2));
      setDagError(null);
      onUpdateField("dag_edges", next);
    };

    return (
      <div
        className="space-y-2.5"
        data-testid="axflow-science-config-CAUSAL_RCA"
      >
        <div className="grid grid-cols-2 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("业务子图", "Subgraph")}
            </label>
            <Input
              data-testid="config-field-subgraph_slug"
              value={readString(cfg, "subgraph_slug", "main")}
              disabled={!canEdit}
              onFocus={() => onFocusField("subgraph_slug")}
              onChange={(e) =>
                onUpdateField(
                  "subgraph_slug",
                  e.target.value.trim() ? e.target.value : undefined
                )
              }
              placeholder="main"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("分析模式", "Run Mode")}
            </label>
            <Select
              data-testid="config-field-run_kind"
              value={runKind}
              disabled={!canEdit}
              onChange={(e) =>
                onUpdateField("run_kind", e.target.value as CausalRunKind)
              }
              className="h-8 w-full"
            >
              {CAUSAL_RCA_RUN_KINDS.map((kind) => (
                <option key={kind} value={kind}>
                  {translateV7SimFlowEnum(kind, locale)}
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("目标异常节点", "Target Node")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-target_node"
            value={readString(cfg, "target_node")}
            disabled={!canEdit}
            onFocus={() => onFocusField("target_node")}
            onChange={(e) => onUpdateField("target_node", e.target.value)}
            placeholder="delivery_delay"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div className="grid grid-cols-3 gap-2">
          <div className="col-span-2">
            <label className="block font-medium mb-1">
              {tx("观测湖表", "Lake Table")}
            </label>
            <Input
              data-testid="config-field-lake_table"
              value={readString(cfg, "lake_table")}
              disabled={!canEdit}
              onFocus={() => onFocusField("lake_table")}
              onChange={(e) =>
                onUpdateField(
                  "lake_table",
                  e.target.value.trim() ? e.target.value : undefined
                )
              }
              placeholder="metrics_snapshot"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("随机种子", "Seed")}
            </label>
            <NumberInput
              data-testid="config-field-random_seed"
              min={0}
              step={1}
              disabled={!canEdit}
              value={readNumber(cfg, "random_seed", 42)}
              onChange={(num) => onUpdateField("random_seed", Math.trunc(num))}
            />
          </div>
        </div>

        <div className="space-y-1.5">
          <label className="block font-medium">
            {tx("因果边列表", "DAG Edges")} ({edges.length})
          </label>
          {edges.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {edges.map((e, idx) => (
                <span
                  key={`${e.src}-${e.dst}-${idx}`}
                  className="inline-flex items-center gap-1 rounded border border-border bg-muted/40 px-1.5 py-0.5 font-mono-tech text-[10px]"
                >
                  {e.src} → {e.dst}
                  {canEdit && (
                    <button
                      type="button"
                      onClick={() =>
                        setEdges(edges.filter((_, i) => i !== idx))
                      }
                      className="text-muted-foreground hover:text-red-500 cursor-pointer"
                      aria-label={tx("移除因果边", "Remove edge")}
                    >
                      <Trash2 className="h-2.5 w-2.5" />
                    </button>
                  )}
                </span>
              ))}
            </div>
          )}
          {canEdit && (
            <div className="flex items-center gap-1.5">
              <Input
                value={newEdgeSrc}
                onChange={(e) => setNewEdgeSrc(e.target.value)}
                placeholder="src"
                className="h-7 font-mono-tech text-xs"
              />
              <span className="text-muted-foreground">→</span>
              <Input
                value={newEdgeDst}
                onChange={(e) => setNewEdgeDst(e.target.value)}
                placeholder="dst"
                className="h-7 font-mono-tech text-xs"
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                aria-label={tx("添加因果边", "Add DAG edge")}
                className="h-7 px-2"
                onClick={() => {
                  const s = newEdgeSrc.trim();
                  const d = newEdgeDst.trim();
                  if (!s || !d || s === d) return;
                  setEdges([...edges, { src: s, dst: d }]);
                  setNewEdgeSrc("");
                  setNewEdgeDst("");
                }}
              >
                <Plus className="h-3 w-3" />
              </Button>
            </div>
          )}
          <Textarea
            data-testid="config-field-dag_edges"
            rows={3}
            value={dagDraft}
            disabled={!canEdit}
            onChange={(e) => {
              const txt = e.target.value;
              setDagDraft(txt);
              try {
                const parsed: unknown = JSON.parse(txt);
                if (Array.isArray(parsed)) {
                  setDagError(null);
                  onUpdateField("dag_edges", parsed);
                } else {
                  setDagError(tx("须为边数组 JSON", "Must be JSON array"));
                }
              } catch {
                setDagError(tx("JSON 语法错误", "Invalid JSON"));
              }
            }}
            className="font-mono-tech text-xs"
          />
          {dagError && (
            <div className="text-[10px] text-[var(--status-err-fg)]">
              {dagError}
            </div>
          )}
        </div>
      </div>
    );
  }

  if (node.kind === "ENTITY_RESOLVE") {
    const mode = readString(cfg, "mode", "DEDUPE") as ErMode;
    const blockingList = readStringArray(cfg.blocking_rules);

    return (
      <div
        className="space-y-2.5"
        data-testid="axflow-science-config-ENTITY_RESOLVE"
      >
        <div className="grid grid-cols-2 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("业务子图", "Subgraph")}
            </label>
            <Input
              data-testid="config-field-subgraph_slug"
              value={readString(cfg, "subgraph_slug", "main")}
              disabled={!canEdit}
              onFocus={() => onFocusField("subgraph_slug")}
              onChange={(e) =>
                onUpdateField(
                  "subgraph_slug",
                  e.target.value.trim() ? e.target.value : undefined
                )
              }
              placeholder="main"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("对齐模式", "Match Mode")}
            </label>
            <Select
              data-testid="config-field-mode"
              value={mode}
              disabled={!canEdit}
              onChange={(e) =>
                onUpdateField("mode", e.target.value as ErMode)
              }
              className="h-8 w-full"
            >
              {ER_MODES.map((m) => (
                <option key={m} value={m}>
                  {translateV7SimFlowEnum(m, locale)}
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("左源湖表", "Left Lake Table")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-left_lake_table"
            value={readString(cfg, "left_lake_table")}
            disabled={!canEdit}
            onFocus={() => onFocusField("left_lake_table")}
            onChange={(e) => onUpdateField("left_lake_table", e.target.value)}
            placeholder="customers_crm"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("右源湖表", "Right Lake Table")}
            {mode === "LINK" && <span className="text-xblue ml-0.5">*</span>}
          </label>
          <Input
            data-testid="config-field-right_lake_table"
            value={readString(cfg, "right_lake_table")}
            disabled={!canEdit}
            onFocus={() => onFocusField("right_lake_table")}
            onChange={(e) =>
              onUpdateField(
                "right_lake_table",
                e.target.value.trim() ? e.target.value : undefined
              )
            }
            placeholder="customers_erp"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("主键列名", "ID Column")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-id_column"
            value={readString(cfg, "id_column", "id")}
            disabled={!canEdit}
            onFocus={() => onFocusField("id_column")}
            onChange={(e) => onUpdateField("id_column", e.target.value)}
            placeholder="id"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div className="grid grid-cols-2 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("审核阈值", "Match Threshold")}
            </label>
            <NumberInput
              data-testid="config-field-match_threshold"
              min={0.5}
              max={1}
              step={0.05}
              disabled={!canEdit}
              value={readNumber(cfg, "match_threshold", 0.7)}
              onChange={(num) => onUpdateField("match_threshold", num)}
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("自动合并阈值", "Auto-Merge Threshold")}
            </label>
            <NumberInput
              data-testid="config-field-auto_merge_threshold"
              min={0.5}
              max={1}
              step={0.05}
              disabled={!canEdit}
              value={readNumber(cfg, "auto_merge_threshold", 0.95)}
              onChange={(num) => onUpdateField("auto_merge_threshold", num)}
            />
          </div>
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("阻塞规则 (每行一条)", "Blocking Rules (1 per line)")}
          </label>
          <Textarea
            data-testid="config-field-blocking_rules"
            rows={2}
            disabled={!canEdit}
            value={blockingList.join("\n")}
            onChange={(e) => {
              const rules = e.target.value
                .split("\n")
                .map((s) => s.trim())
                .filter(Boolean);
              onUpdateField("blocking_rules", rules);
            }}
            placeholder="l.city = r.city"
            className="font-mono-tech text-xs"
          />
        </div>

        <div>
          <label className="block font-medium mb-1">
            {tx("字段比较规则 (JSON)", "Comparisons (JSON)")}
          </label>
          <Textarea
            data-testid="config-field-comparisons"
            rows={3}
            disabled={!canEdit}
            value={comparisonsDraft}
            onChange={(e) => {
              const txt = e.target.value;
              setComparisonsDraft(txt);
              try {
                const parsed: unknown = JSON.parse(txt);
                if (Array.isArray(parsed)) {
                  setComparisonsError(null);
                  onUpdateField("comparisons", parsed);
                } else {
                  setComparisonsError(tx("须为数组 JSON", "Must be JSON array"));
                }
              } catch {
                setComparisonsError(tx("JSON 语法错误", "Invalid JSON"));
              }
            }}
            className="font-mono-tech text-xs"
          />
          {comparisonsError && (
            <div className="text-[10px] text-[var(--status-err-fg)] mt-0.5">
              {comparisonsError}
            </div>
          )}
        </div>
      </div>
    );
  }

  if (node.kind === "FORECAST_SERIES") {
    const modelKind = readString(cfg, "model_kind", "AUTO_ETS") as ForecastModelKind;
    const reconciliation = readString(
      cfg,
      "reconciliation",
      "NONE"
    ) as ForecastReconciliation;
    const horizonSteps = readNumber(cfg, "horizon_steps", 7);
    const embargoSteps = readNumber(cfg, "embargo_steps", 7);
    const embargoWarning =
      modelKind === "LIGHTGBM_CONFORMAL" && embargoSteps < horizonSteps;

    return (
      <div
        className="space-y-2.5"
        data-testid="axflow-science-config-FORECAST_SERIES"
      >
        <div>
          <label className="block font-medium mb-1">
            {tx("数据集名称", "Dataset Name")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-dataset_name"
            value={readString(cfg, "dataset_name")}
            disabled={!canEdit}
            onFocus={() => onFocusField("dataset_name")}
            onChange={(e) => onUpdateField("dataset_name", e.target.value)}
            placeholder="sales_daily"
            className="h-8 font-mono-tech text-xs"
          />
        </div>

        <div className="grid grid-cols-3 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("时间列", "Time Col")}
            </label>
            <Input
              data-testid="config-field-time_col"
              value={readString(cfg, "time_col", "ts")}
              disabled={!canEdit}
              onFocus={() => onFocusField("time_col")}
              onChange={(e) => onUpdateField("time_col", e.target.value)}
              placeholder="ts"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("实体列", "Entity Col")}
            </label>
            <Input
              data-testid="config-field-entity_col"
              value={readString(cfg, "entity_col", "entity_id")}
              disabled={!canEdit}
              onFocus={() => onFocusField("entity_col")}
              onChange={(e) => onUpdateField("entity_col", e.target.value)}
              placeholder="entity_id"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("数值列", "Value Col")}
            </label>
            <Input
              data-testid="config-field-value_col"
              value={readString(cfg, "value_col", "value")}
              disabled={!canEdit}
              onFocus={() => onFocusField("value_col")}
              onChange={(e) => onUpdateField("value_col", e.target.value)}
              placeholder="value"
              className="h-8 font-mono-tech text-xs"
            />
          </div>
        </div>

        <div className="grid grid-cols-2 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("预测模型", "Model")}
            </label>
            <Select
              data-testid="config-field-model_kind"
              value={modelKind}
              disabled={!canEdit}
              onChange={(e) =>
                onUpdateField("model_kind", e.target.value as ForecastModelKind)
              }
              className="h-8 w-full"
            >
              {FORECAST_MODEL_KINDS.map((m) => (
                <option key={m} value={m}>
                  {translateV7SimFlowEnum(m, locale)}
                </option>
              ))}
            </Select>
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("层级协调", "Reconciliation")}
            </label>
            <Select
              data-testid="config-field-reconciliation"
              value={reconciliation}
              disabled={!canEdit}
              onChange={(e) =>
                onUpdateField(
                  "reconciliation",
                  e.target.value as ForecastReconciliation
                )
              }
              className="h-8 w-full"
            >
              {FORECAST_RECONCILIATIONS.map((r) => (
                <option key={r} value={r}>
                  {translateV7SimFlowEnum(r, locale)}
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div className="grid grid-cols-3 gap-2">
          <div>
            <label className="block font-medium mb-1">
              {tx("预测步长", "Horizon")}
              <span className="text-xblue ml-0.5">*</span>
            </label>
            <NumberInput
              data-testid="config-field-horizon_steps"
              min={1}
              max={365}
              step={1}
              disabled={!canEdit}
              value={horizonSteps}
              onChange={(num) =>
                onUpdateField("horizon_steps", Math.max(1, Math.trunc(num)))
              }
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("隔离步长", "Embargo")}
            </label>
            <NumberInput
              data-testid="config-field-embargo_steps"
              min={0}
              max={730}
              step={1}
              disabled={!canEdit}
              value={embargoSteps}
              onChange={(num) =>
                onUpdateField("embargo_steps", Math.max(0, Math.trunc(num)))
              }
            />
          </div>
          <div>
            <label className="block font-medium mb-1">
              {tx("显著性 α", "Alpha")}
            </label>
            <NumberInput
              data-testid="config-field-conformal_alpha"
              min={0.01}
              max={0.49}
              step={0.01}
              disabled={!canEdit}
              value={readNumber(cfg, "conformal_alpha", 0.1)}
              onChange={(num) => onUpdateField("conformal_alpha", num)}
            />
          </div>
        </div>

        {embargoWarning && (
          <div className="flex items-center gap-1.5 rounded-md border border-[var(--status-warn-border)] bg-[var(--status-warn-bg)] px-2.5 py-1.5 text-[11px] text-[var(--status-warn-fg)]">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            <span>
              {tx(
                "梯度提升共形模式要求隔离步长不小于预测步长",
                "Conformal gradient boosting requires embargo_steps >= horizon_steps"
              )}
            </span>
          </div>
        )}

        <div>
          <label className="block font-medium mb-1">
            {tx("输出数据集", "Output Dataset")}
          </label>
          <Input
            data-testid="config-field-output_dataset"
            value={readString(cfg, "output_dataset")}
            disabled={!canEdit}
            onFocus={() => onFocusField("output_dataset")}
            onChange={(e) =>
              onUpdateField(
                "output_dataset",
                e.target.value.trim() ? e.target.value : undefined
              )
            }
            placeholder="sales_forecast_out"
            className="h-8 font-mono-tech text-xs"
          />
        </div>
      </div>
    );
  }

  // FMU_CO_SIM
  const outputVars = readStringArray(cfg.output_vars);
  return (
    <div
      className="space-y-2.5"
      data-testid="axflow-science-config-FMU_CO_SIM"
    >
      <div className="grid grid-cols-2 gap-2">
        <div>
          <label className="block font-medium mb-1">
            {tx("业务子图", "Subgraph")}
          </label>
          <Input
            data-testid="config-field-subgraph_slug"
            value={readString(cfg, "subgraph_slug", "main")}
            disabled={!canEdit}
            onFocus={() => onFocusField("subgraph_slug")}
            onChange={(e) =>
              onUpdateField(
                "subgraph_slug",
                e.target.value.trim() ? e.target.value : undefined
              )
            }
            placeholder="main"
            className="h-8 font-mono-tech text-xs"
          />
        </div>
        <div>
          <label className="block font-medium mb-1">
            {tx("模型标识", "Model Slug")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <Input
            data-testid="config-field-model_slug"
            value={readString(cfg, "model_slug")}
            disabled={!canEdit}
            onFocus={() => onFocusField("model_slug")}
            onChange={(e) => onUpdateField("model_slug", e.target.value)}
            placeholder="thermal-plant-v1"
            className="h-8 font-mono-tech text-xs"
          />
        </div>
      </div>

      <div className="grid grid-cols-3 gap-2">
        <div>
          <label className="block font-medium mb-1">
            {tx("起始时间", "Start Time")}
          </label>
          <NumberInput
            data-testid="config-field-start_time"
            step={0.5}
            disabled={!canEdit}
            value={readNumber(cfg, "start_time", 0)}
            onChange={(num) => onUpdateField("start_time", num)}
          />
        </div>
        <div>
          <label className="block font-medium mb-1">
            {tx("结束时间", "Stop Time")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <NumberInput
            data-testid="config-field-stop_time"
            step={1}
            disabled={!canEdit}
            value={readNumber(cfg, "stop_time", 10)}
            onChange={(num) => onUpdateField("stop_time", num)}
          />
        </div>
        <div>
          <label className="block font-medium mb-1">
            {tx("仿真步长", "Step Size")}
            <span className="text-xblue ml-0.5">*</span>
          </label>
          <NumberInput
            data-testid="config-field-step_size"
            min={0.001}
            step={0.1}
            disabled={!canEdit}
            value={readNumber(cfg, "step_size", 0.5)}
            onChange={(num) => onUpdateField("step_size", num)}
          />
        </div>
      </div>

      <div>
        <label className="block font-medium mb-1">
          {tx("输出变量 (逗号分隔)", "Output Vars (CSV)")}
        </label>
        <Input
          data-testid="config-field-output_vars"
          value={outputVars.join(", ")}
          disabled={!canEdit}
          onChange={(e) => {
            const list = e.target.value
              .split(",")
              .map((s) => s.trim())
              .filter(Boolean);
            onUpdateField("output_vars", list);
          }}
          placeholder="y_out, temp"
          className="h-8 font-mono-tech text-xs"
        />
        {outputVars.length > 0 && (
          <div className="flex flex-wrap gap-1 mt-1">
            {outputVars.map((v) => (
              <Badge key={v} variant="outline" className="font-mono-tech">
                {v}
              </Badge>
            ))}
          </div>
        )}
      </div>

      <div>
        <label className="block font-medium mb-1">
          {tx("初始参数 (JSON)", "Start Values (JSON)")}
        </label>
        <Textarea
          data-testid="config-field-start_values"
          rows={3}
          disabled={!canEdit}
          value={startValsDraft}
          onChange={(e) => {
            const txt = e.target.value;
            setStartValsDraft(txt);
            try {
              const parsed: unknown = JSON.parse(txt);
              if (
                typeof parsed === "object" &&
                parsed !== null &&
                !Array.isArray(parsed)
              ) {
                setStartValsError(null);
                onUpdateField("start_values", parsed);
              } else {
                setStartValsError(tx("须为键值对象", "Must be JSON object"));
              }
            } catch {
              setStartValsError(tx("JSON 语法错误", "Invalid JSON"));
            }
          }}
          className="font-mono-tech text-xs"
        />
        {startValsError && (
          <div className="text-[10px] text-[var(--status-err-fg)] mt-0.5">
            {startValsError}
          </div>
        )}
      </div>
    </div>
  );
}
