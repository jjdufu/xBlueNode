import { useEffect, useMemo, useState } from "react";
import { Braces, FormInput, Sparkles, Trash2 } from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7SimFlowEnum } from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";
import {
  computeDagAncestors,
  type BackoffStrategy,
  type FlowEdgeDef,
  type FlowNodeDef,
  type JoinMode,
  type JsonSchemaPropertySpec,
  type OnFailure,
  type OperatorSpecDto,
} from "@/lib/api/axflow";
import type { FlowOperator } from "@/lib/api/enums";
import {
  Badge,
  Button,
  EmptyState,
  Input,
  NumberInput,
  Select,
  Switch,
  Textarea,
} from "@/components/ui/primitives";
import { resolveOperatorDesc } from "./OperatorPalette";
import {
  isScienceFlowOperator,
  ScienceOperatorConfigSection,
} from "./ScienceOperatorConfigSection";

function suggestedOutputPathsForOperator(kind: FlowOperator): string[] {
  switch (kind) {
    case "SOURCE_INGEST":
      return ["rows_written", "snapshot_id", "job_id"];
    case "SQL_TRANSFORM":
      return ["row_count", "rows", "dataset_id"];
    case "LLM_EXTRACT":
      return ["result"];
    case "XBLUE_MAP":
      return ["nodes_upserted", "links_upserted"];
    case "AGG_TRIGGER":
      return ["nodes_changed"];
    case "CAUSAL_SIM":
      return ["affected_count", "impacts_top"];
    case "HUMAN_APPROVAL":
      return ["approved", "comment", "decided_by"];
    case "ACTION_EMIT":
      return ["done", "dry_run", "failed"];
    case "HTTP_CALL":
      return ["status", "body"];
    case "AGENT_TASK":
      return ["answer"];
    case "TABULAR_SCORE":
      return ["scored_rows", "regime_code", "boundary_margin", "model_id", "maturity"];
    case "PANEL_REPLAY":
      return ["replay_id", "terminal_multiple", "max_drawdown", "retention_rate"];
    case "OPTIMIZE_SOLVE":
      return ["optimization_id", "status", "objective_value", "proposed_actions", "verified_by_forward_kernel"];
    case "CAUSAL_RCA":
      return ["run_id", "target_node", "attributions"];
    case "ENTITY_RESOLVE":
      return ["run_id", "mode", "candidate_count", "summary"];
    case "FORECAST_SERIES":
      return ["run_id", "empirical_coverage", "max_reconciliation_error", "output_dataset"];
    case "FMU_CO_SIM":
      return ["fmi_version", "timestamps", "outputs"];
  }
}

const OPERATOR_FIELD_LABELS_ZH: Readonly<Record<string, string>> = {
  full: "全图重算",
  full_type: "按节点类型重算",
  type_name: "目标节点类型",
  node_ids: "指定节点列表",
  sql: "SQL 查询语句",
  dataset_id: "目标数据集",
  dataset_name: "数据集名称",
  source_id: "数据源连接",
  document_id: "目标文档",
  prompt: "模型提取指令",
  instruction: "执行指令",
  model: "推理模型",
  method: "HTTP 方法",
  url: "目标地址 URL",
  headers: "请求头 JSON",
  body: "请求体",
  timeout_ms: "请求超时 (ms)",
  sandbox_id: "推演沙盘",
  scenario_id: "推演场景",
  agent_id: "目标智能体",
  message: "任务消息内容",
  approver_roles: "审批角色列表",
  action_name: "执行动作名称",
  dry_run: "空跑校验",
  limit: "结果条数上限",
  model_key: "模型键名",
  input_dataset: "输入数据集",
  output_dataset: "输出数据集",
  regime_output_dataset: "状态输出表",
  mode: "运行模式",
  replay_name: "回放名称",
  subgraph_slug: "目标子图",
  max_slots: "槽位上限",
  holding_steps: "持有步数",
  origin_mode: "起跑模式",
  output_series_dataset: "轨迹输出表",
  spec: "求解规格",
  solver_kind: "求解策略",
  run_kind: "分析模式",
  target_node: "目标异常节点",
  lake_table: "湖表名称",
  dag_edges: "因果边列表",
  random_seed: "随机种子",
  left_lake_table: "左源湖表",
  right_lake_table: "右源湖表",
  id_column: "主键列名",
  blocking_rules: "阻塞规则",
  comparisons: "字段比较规则",
  match_threshold: "审核阈值",
  auto_merge_threshold: "自动合并阈值",
  time_col: "时间列",
  entity_col: "实体列",
  value_col: "数值列",
  model_kind: "预测模型",
  reconciliation: "层级协调策略",
  horizon_steps: "预测步长",
  embargo_steps: "隔离步长",
  conformal_alpha: "显著性水平",
  model_slug: "模型标识",
  start_time: "起始时间",
  stop_time: "结束时间",
  step_size: "仿真步长",
  output_vars: "输出变量",
  start_values: "初始参数",
};

const OPERATOR_FIELD_LABELS_EN: Readonly<Record<string, string>> = {
  model_key: "Model Key",
  input_dataset: "Input Dataset",
  output_dataset: "Output Dataset",
  regime_output_dataset: "Regime Dataset",
  mode: "Mode",
  replay_name: "Replay Name",
  subgraph_slug: "Subgraph",
  max_slots: "Max Slots",
  holding_steps: "Holding Steps",
  origin_mode: "Origin Mode",
  output_series_dataset: "Output Dataset",
  spec: "Spec",
  solver_kind: "Solver Strategy",
  run_kind: "Analysis Mode",
  target_node: "Target Node",
  lake_table: "Lake Table",
  dag_edges: "DAG Edges",
  random_seed: "Random Seed",
  left_lake_table: "Left Lake Table",
  right_lake_table: "Right Lake Table",
  id_column: "ID Column",
  blocking_rules: "Blocking Rules",
  comparisons: "Comparisons",
  match_threshold: "Match Threshold",
  auto_merge_threshold: "Auto-Merge Threshold",
  time_col: "Time Column",
  entity_col: "Entity Column",
  value_col: "Value Column",
  model_kind: "Forecast Model",
  reconciliation: "Reconciliation",
  horizon_steps: "Horizon Steps",
  embargo_steps: "Embargo Steps",
  conformal_alpha: "Conformal Alpha",
  model_slug: "Model Slug",
  start_time: "Start Time",
  stop_time: "Stop Time",
  step_size: "Step Size",
  output_vars: "Output Variables",
  start_values: "Start Values",
};

const FALLBACK_OPERATOR_PROPERTIES: Partial<
  Record<FlowOperator, Record<string, JsonSchemaPropertySpec>>
> = {
  TABULAR_SCORE: {
    model_key: { type: "string", description: "score_model_v1" },
    input_dataset: { type: "string", description: "panel_features" },
    output_dataset: { type: "string", description: "panel_scored" },
    regime_output_dataset: { type: "string", description: "panel_regimes" },
    mode: {
      type: "string",
      enum: ["EVALUATE", "TRAIN_PROPOSED"],
      default: "EVALUATE",
    },
  },
  PANEL_REPLAY: {
    replay_name: { type: "string", description: "daily-replay" },
    subgraph_slug: { type: "string", default: "main", description: "main" },
    max_slots: { type: "integer", minimum: 1, maximum: 1024, default: 12 },
    holding_steps: { type: "integer", minimum: 1, maximum: 1000, default: 60 },
    origin_mode: {
      type: "string",
      enum: ["SINGLE_ORIGIN", "ALL_ORIGINS"],
      default: "SINGLE_ORIGIN",
    },
    output_series_dataset: {
      type: "string",
      description: "replay_trajectory",
    },
    spec: { type: "object", default: {} },
  },
};

function isNonNullSchemaBranch(v: JsonSchemaPropertySpec): boolean {
  if (typeof v?.type === "string") return v.type !== "null";
  if (Array.isArray(v?.type)) return v.type.some((t) => t !== "null");
  return Boolean(v && (v.enum || v.items || v.properties));
}

function unwrapNullableSchema(prop: JsonSchemaPropertySpec): JsonSchemaPropertySpec {
  const variants = prop.anyOf ?? prop.oneOf;
  if (Array.isArray(variants) && variants.length > 0) {
    const nonNullVariants = variants.filter(isNonNullSchemaBranch);
    // Prefer strongly typed branches (boolean, number, array, enum) over template-string fallback patterns
    const nonTemplate = nonNullVariants.find(
      (v) => !(typeof v.pattern === "string" && v.pattern.includes("\\{\\{"))
    );
    const chosen = nonTemplate ?? nonNullVariants[0];
    if (chosen) {
      return {
        ...prop,
        ...chosen,
        title: prop.title ?? chosen.title,
        description: prop.description ?? chosen.description,
        default: prop.default ?? chosen.default,
      };
    }
  }
  return prop;
}

function primaryJsonSchemaType(prop: JsonSchemaPropertySpec): string {
  const resolved = unwrapNullableSchema(prop);
  if (Array.isArray(resolved.type)) {
    return resolved.type.find((t) => t !== "null") ?? "string";
  }
  if (resolved.type) return resolved.type;
  if (resolved.items) return "array";
  if (resolved.properties) return "object";
  return "string";
}

export interface NodeConfigFormProps {
  node: FlowNodeDef | null;
  allNodes: FlowNodeDef[];
  allEdges: FlowEdgeDef[];
  operators: OperatorSpecDto[];
  selectedEdge: { index: number; edge: FlowEdgeDef } | null;
  onChangeNode: (updated: FlowNodeDef) => void;
  onDeleteNode: (nodeId: string) => void;
  onUpdateEdge: (index: number, updated: FlowEdgeDef) => void;
  onDeleteEdge: (index: number) => void;
}

export function NodeConfigForm({
  node,
  allNodes,
  allEdges,
  operators,
  selectedEdge,
  onChangeNode,
  onDeleteNode,
  onUpdateEdge,
  onDeleteEdge,
}: NodeConfigFormProps) {
  const { isZh, locale, tx } = useI18n();
  const { can } = usePrincipal();
  const canEdit = can("FLOW_EDIT");

  const [rawJsonMode, setRawJsonMode] = useState(false);
  const [rawJsonDraft, setRawJsonDraft] = useState("{}");
  const [rawJsonError, setRawJsonError] = useState<string | null>(null);
  const [objectDrafts, setObjectDrafts] = useState<Record<string, string>>({});
  const [objectErrors, setObjectErrors] = useState<Record<string, string>>({});
  const [focusedFieldKey, setFocusedFieldKey] = useState<string | null>(null);

  useEffect(() => {
    if (!node) return;
    setRawJsonDraft(JSON.stringify(node.config, null, 2));
    setRawJsonError(null);
    setObjectDrafts({});
    setObjectErrors({});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [node?.id]);

  const operatorSpec = useMemo(
    () => (node ? (operators.find((o) => o.kind === node.kind) ?? null) : null),
    [node, operators]
  );

  const ancestors = useMemo(
    () => (node ? computeDagAncestors(node.id, allNodes, allEdges) : []),
    [node, allNodes, allEdges]
  );

  const schemaProperties = useMemo(() => {
    const fromServer = operatorSpec?.config_schema.properties ?? {};
    const fallback = node ? (FALLBACK_OPERATOR_PROPERTIES[node.kind] ?? {}) : {};
    const merged: Record<string, JsonSchemaPropertySpec> = {
      ...fallback,
      ...fromServer,
    };
    return Object.entries(merged);
  }, [node, operatorSpec]);

  const requiredSet = useMemo(
    () => new Set(operatorSpec?.config_schema.required ?? []),
    [operatorSpec]
  );

  if (!node && selectedEdge) {
    const { index, edge } = selectedEdge;
    return (
      <div className="space-y-4 text-xs" data-testid="axflow-edge-config-form">
        <div className="flex items-center justify-between border-b border-border pb-2">
          <div>
            <div className="font-semibold">
              {tx("依赖边条件", "Dependency Condition")}
            </div>
            <div className="font-mono-tech text-[11px] text-xblue mt-0.5">
              {edge.from} → {edge.to}
            </div>
          </div>
          {canEdit && (
            <Button
              type="button"
              variant="danger"
              size="sm"
              onClick={() => onDeleteEdge(index)}
            >
              <Trash2 className="h-3.5 w-3.5" />
              {tx("删除边", "Delete")}
            </Button>
          )}
        </div>

        <div className="space-y-1.5">
          <label className="block font-medium">
            {tx("分支守卫条件", "Guard Expression")}
          </label>
          <Input
            data-testid="inspector-edge-when-input"
            value={edge.when ?? ""}
            disabled={!canEdit}
            onChange={(e) =>
              onUpdateEdge(index, {
                ...edge,
                when: e.target.value.length > 0 ? e.target.value : null,
              })
            }
            placeholder="n > 0"
            className="h-8 font-mono-tech text-xs"
          />
          <p className="text-[11px] text-muted-foreground">
            {tx(
              "按上游输出字段求值；不满足时下游按汇合策略跳过",
              "Evaluated against upstream output fields"
            )}
          </p>
        </div>

        {canEdit && (
          <div className="flex flex-wrap gap-1.5">
            {[
              "n > 0",
              "row_count > 0",
              "approved == true",
              "affected_count > 0",
            ].map((expr) => (
              <button
                key={expr}
                type="button"
                onClick={() => onUpdateEdge(index, { ...edge, when: expr })}
                className="rounded-md border border-border bg-muted px-2 py-0.5 font-mono-tech text-[10px] hover:border-xblue cursor-pointer"
              >
                {expr}
              </button>
            ))}
          </div>
        )}
      </div>
    );
  }

  if (!node) {
    return (
      <div data-testid="axflow-node-config-empty">
        <EmptyState
          title={tx("未选中算子节点或依赖边", "No step or edge selected")}
        />
      </div>
    );
  }

  const updateConfigField = (key: string, val: unknown) => {
    if (!canEdit) return;
    const nextCfg: Record<string, unknown> = { ...node.config };
    if (
      node.kind === "PANEL_REPLAY" &&
      (key === "max_slots" || key === "holding_steps" || key === "origin_mode")
    ) {
      delete nextCfg.max_slots;
      delete nextCfg.holding_steps;
      delete nextCfg.origin_mode;
      const prevSpec =
        typeof nextCfg.spec === "object" &&
        nextCfg.spec !== null &&
        !Array.isArray(nextCfg.spec)
          ? { ...(nextCfg.spec as Record<string, unknown>) }
          : {};
      if (key === "max_slots" && typeof val === "number") {
        prevSpec.slot_count = val;
      } else if (key === "holding_steps" && typeof val === "number") {
        prevSpec.tenure_steps = val;
      } else if (key === "origin_mode" && typeof val === "string") {
        prevSpec.origin_mode = val;
      }
      nextCfg.spec = prevSpec;
    } else if (val === undefined) {
      delete nextCfg[key];
    } else {
      nextCfg[key] = val;
    }
    onChangeNode({ ...node, config: nextCfg });
    setRawJsonDraft(JSON.stringify(nextCfg, null, 2));
  };

  const insertTemplatePlaceholder = (token: string) => {
    if (!canEdit) return;
    if (rawJsonMode) {
      const next = `${rawJsonDraft}\n`
        ? rawJsonDraft.replace(/\}\s*$/, `  "_ref": "${token}"\n}`)
        : rawJsonDraft;
      setRawJsonDraft(next);
      return;
    }

    const stringKeys = schemaProperties
      .filter(([, p]) => primaryJsonSchemaType(p) === "string")
      .map(([k]) => k);
    const targetKey =
      focusedFieldKey && stringKeys.includes(focusedFieldKey)
        ? focusedFieldKey
        : stringKeys[0];

    if (targetKey) {
      const prev =
        typeof node.config[targetKey] === "string"
          ? (node.config[targetKey] as string)
          : "";
      const nextVal = prev ? `${prev} ${token}` : token;
      updateConfigField(targetKey, nextVal);
    }
  };

  const opDescription = operatorSpec
    ? resolveOperatorDesc(operatorSpec, isZh)
    : "";

  return (
    <div className="space-y-3.5 text-xs" data-testid="axflow-node-config-form">
      {/* Node Header */}
      <div className="flex items-start justify-between gap-2 border-b border-border pb-2.5">
        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="font-mono-tech font-semibold text-sm">
              {node.id}
            </span>
            <Badge variant="xblue">{node.kind}</Badge>
          </div>
          {opDescription && (
            <p className="text-[11px] text-muted-foreground mt-0.5">
              {opDescription}
            </p>
          )}
        </div>
        {canEdit && (
          <Button
            type="button"
            variant="danger"
            size="sm"
            data-testid="delete-node-btn"
            onClick={() => onDeleteNode(node.id)}
          >
            <Trash2 className="h-3 w-3" />
            {tx("删除", "Delete")}
          </Button>
        )}
      </div>

      {/* Execution & Resilience Controls (Collapsible so Operator Params sit above fold) */}
      <div>
        <label className="block font-medium mb-1">
          {tx("节点名称", "Step Name")}
        </label>
        <Input
          data-testid="node-label-input"
          value={node.label}
          disabled={!canEdit}
          onChange={(e) => onChangeNode({ ...node, label: e.target.value })}
          className="h-8 text-xs"
          placeholder={tx("同步订单数据", "Sync orders")}
        />
      </div>

      <details className="rounded-md border border-border bg-muted/20 px-2.5 py-2 group">
        <summary className="cursor-pointer text-[11px] font-medium flex items-center justify-between select-none list-none">
          <span>
            {tx("执行与容错策略", "Execution & Retry Policy")}
          </span>
          <span className="font-mono-tech text-[10px] text-muted-foreground">
            {node.timeout_s}s · {tx("重试", "Retry")}×{node.retry.max_attempts}
          </span>
        </summary>
        <div className="pt-2.5 mt-2 border-t border-border/60 space-y-2.5">
          <div className="grid grid-cols-1 @[290px]:grid-cols-2 gap-2.5">
            <div className="min-w-0">
              <label className="block font-medium mb-1">
                {tx("超时上限 (秒)", "Timeout (s)")}
              </label>
              <NumberInput
                min={1}
                max={86400}
                step={30}
                disabled={!canEdit}
                value={node.timeout_s}
                onChange={(val) =>
                  onChangeNode({
                    ...node,
                    timeout_s: Math.min(86400, Math.max(1, val || 600)),
                  })
                }
              />
            </div>

            <div>
              <label className="block font-medium mb-1">
                {tx("失败策略", "Failure Policy")}
              </label>
              <Select
                value={node.on_failure}
                disabled={!canEdit}
                onChange={(e) =>
                  onChangeNode({
                    ...node,
                    on_failure: e.target.value as OnFailure,
                  })
                }
                className="h-8 w-full px-2 font-mono-tech"
              >
                <option value="FAIL_RUN">
                  {tx("终止流程", "Abort Run")}
                </option>
                <option value="CONTINUE">
                  {tx("继续分支", "Continue")}
                </option>
              </Select>
            </div>

            <div className="col-span-2">
              <label className="block font-medium mb-1">
                {tx("前驱汇合策略", "Join Policy")}
              </label>
              <Select
                value={node.join}
                disabled={!canEdit}
                onChange={(e) =>
                  onChangeNode({
                    ...node,
                    join: e.target.value as JoinMode,
                  })
                }
                className="h-8 w-full px-2"
              >
                <option value="ALL_SUCCESS">
                  {tx("全部入边满足", "All Active")}
                </option>
                <option value="ANY_SUCCESS">
                  {tx("任一入边满足", "Any Active")}
                </option>
                <option value="ALL_DONE">
                  {tx("全部前驱终态", "All Settled")}
                </option>
              </Select>
            </div>
          </div>

          <div className="grid grid-cols-1 @[290px]:grid-cols-2 gap-2 pt-2 border-t border-border/50">
            <div className="min-w-0">
              <label className="block text-[10px] text-muted-foreground mb-0.5">
                {tx("最大尝试", "Max Retries")}
              </label>
              <NumberInput
                min={1}
                max={10}
                disabled={!canEdit}
                value={node.retry.max_attempts}
                onChange={(val) =>
                  onChangeNode({
                    ...node,
                    retry: {
                      ...node.retry,
                      max_attempts: Math.min(10, Math.max(1, val || 1)),
                    },
                  })
                }
              />
            </div>
            <div>
              <label className="block text-[10px] text-muted-foreground mb-0.5">
                {tx("退避间隔 (s)", "Interval (s)")}
              </label>
              <NumberInput
                min={1}
                max={3600}
                step={5}
                disabled={!canEdit}
                value={node.retry.backoff_s}
                onChange={(val) =>
                  onChangeNode({
                    ...node,
                    retry: {
                      ...node.retry,
                      backoff_s: Math.min(3600, Math.max(1, val || 10)),
                    },
                  })
                }
              />
            </div>
            <div className="col-span-2">
              <label className="block text-[10px] text-muted-foreground mb-0.5">
                {tx("退避方式", "Backoff")}
              </label>
              <Select
                value={node.retry.backoff}
                disabled={!canEdit}
                onChange={(e) =>
                  onChangeNode({
                    ...node,
                    retry: {
                      ...node.retry,
                      backoff: e.target.value as BackoffStrategy,
                    },
                  })
                }
                className="h-8 w-full px-2 font-mono-tech text-xs"
              >
                <option value="FIXED">{tx("固定间隔 (FIXED)", "FIXED")}</option>
                <option value="EXPONENTIAL">
                  {tx("指数退避 (EXPONENTIAL)", "EXPONENTIAL")}
                </option>
              </Select>
            </div>
          </div>
        </div>
      </details>

      {/* Operator Config Section */}
      <div className="space-y-2 pt-1 border-t border-border">
        <div className="flex items-center justify-between">
          <span className="font-semibold">
            {tx("算子参数", "Parameters")}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-[11px]"
            data-testid="toggle-config-json-btn"
            onClick={() => {
              if (!rawJsonMode) {
                setRawJsonDraft(JSON.stringify(node.config, null, 2));
                setRawJsonError(null);
              }
              setRawJsonMode((v) => !v);
            }}
          >
            {rawJsonMode ? (
              <>
                <FormInput className="h-3 w-3" />
                {tx("表单视图", "Form")}
              </>
            ) : (
              <>
                <Braces className="h-3 w-3" />
                {tx("JSON 视图", "JSON")}
              </>
            )}
          </Button>
        </div>

        {rawJsonMode || (schemaProperties.length === 0 && !isScienceFlowOperator(node.kind)) ? (
          <div className="space-y-1">
            <Textarea
              data-testid="node-config-raw-json"
              rows={7}
              value={rawJsonDraft}
              disabled={!canEdit}
              onChange={(e) => {
                const txt = e.target.value;
                setRawJsonDraft(txt);
                try {
                  const parsed: unknown = JSON.parse(txt);
                  if (
                    typeof parsed === "object" &&
                    parsed !== null &&
                    !Array.isArray(parsed)
                  ) {
                    setRawJsonError(null);
                    onChangeNode({
                      ...node,
                      config: parsed as Record<string, unknown>,
                    });
                  } else {
                    setRawJsonError(
                      tx("参数需为 JSON 对象", "Config must be JSON object")
                    );
                  }
                } catch (err) {
                  setRawJsonError(
                    err instanceof Error
                      ? err.message
                      : tx("JSON 语法错误", "Invalid JSON")
                  );
                }
              }}
              className="font-mono-tech text-xs"
            />
            {rawJsonError && (
              <div className="text-[11px] text-red-600 dark:text-red-400">
                {rawJsonError}
              </div>
            )}
          </div>
        ) : isScienceFlowOperator(node.kind) ? (
          <ScienceOperatorConfigSection
            node={node}
            canEdit={canEdit}
            onUpdateField={updateConfigField}
            onFocusField={setFocusedFieldKey}
          />
        ) : (
          <div className="space-y-2.5">
            {schemaProperties.map(([propKey, rawSpec]) => {
              const propSpec = unwrapNullableSchema(rawSpec);
              const pType = primaryJsonSchemaType(propSpec);
              const isRequired = requiredSet.has(propKey);
              const replaySpecObj =
                node.kind === "PANEL_REPLAY" &&
                typeof node.config.spec === "object" &&
                node.config.spec !== null &&
                !Array.isArray(node.config.spec)
                  ? (node.config.spec as Record<string, unknown>)
                  : undefined;
              const replayAliasVal =
                propKey === "max_slots"
                  ? replaySpecObj?.slot_count
                  : propKey === "holding_steps"
                    ? replaySpecObj?.tenure_steps
                    : propKey === "origin_mode"
                      ? replaySpecObj?.origin_mode
                      : undefined;
              const val = replayAliasVal ?? node.config[propKey] ?? propSpec.default;
              const fieldLabel = isZh
                ? (propSpec.title ?? OPERATOR_FIELD_LABELS_ZH[propKey] ?? propKey)
                : (propSpec.title ?? OPERATOR_FIELD_LABELS_EN[propKey] ?? propKey);

              if (Array.isArray(propSpec.enum) && propSpec.enum.length > 0) {
                return (
                  <div key={propKey}>
                    <label className="block font-medium mb-1">
                      {fieldLabel}
                      {isRequired && <span className="text-xblue ml-0.5">*</span>}
                    </label>
                    <Select
                      data-testid={`config-field-${propKey}`}
                      value={String(val ?? propSpec.enum[0])}
                      disabled={!canEdit}
                      onChange={(e) => updateConfigField(propKey, e.target.value)}
                      className="h-8 w-full font-mono-tech"
                    >
                      {propSpec.enum.map((opt) => (
                        <option key={String(opt)} value={String(opt)}>
                          {translateV7SimFlowEnum(String(opt), locale)}
                        </option>
                      ))}
                    </Select>
                  </div>
                );
              }

              const isTemplateStringValue =
                typeof val === "string" && /^\s*\{\{.+\}\}\s*$/.test(val);

              if (pType === "boolean" && !isTemplateStringValue) {
                return (
                  <div
                    key={propKey}
                    className="flex items-center justify-between rounded-md bg-muted/30 px-2.5 py-2"
                  >
                    <label htmlFor={`config-field-${propKey}`}>{fieldLabel}</label>
                    <Switch
                      id={`config-field-${propKey}`}
                      data-testid={`config-field-${propKey}`}
                      checked={Boolean(val)}
                      disabled={!canEdit}
                      onCheckedChange={(checked) =>
                        updateConfigField(propKey, checked)
                      }
                      aria-label={fieldLabel}
                    />
                  </div>
                );
              }

              if (pType === "integer" || pType === "number") {
                return (
                  <div key={propKey}>
                    <label className="block font-medium mb-1">
                      {fieldLabel}
                      {isRequired && <span className="text-xblue ml-0.5">*</span>}
                    </label>
                    <NumberInput
                      data-testid={`config-field-${propKey}`}
                      min={propSpec.minimum}
                      max={propSpec.maximum}
                      step={pType === "integer" ? 1 : 0.1}
                      disabled={!canEdit}
                      value={typeof val === "number" ? val : 0}
                      onChange={(num) => {
                        const clean =
                          pType === "integer" ? Math.trunc(num) : num;
                        if (Number.isFinite(clean)) {
                          updateConfigField(propKey, clean);
                        }
                      }}
                    />
                  </div>
                );
              }

              if (pType === "object" || pType === "array") {
                const textValue =
                  objectDrafts[propKey] ??
                  JSON.stringify(
                    val ?? (pType === "array" ? [] : {}),
                    null,
                    2
                  );
                return (
                  <div key={propKey}>
                    <label className="block font-medium mb-1">
                      {fieldLabel}
                    </label>
                    <Textarea
                      data-testid={`config-field-${propKey}`}
                      rows={3}
                      value={textValue}
                      disabled={!canEdit}
                      onChange={(e) => {
                        const txt = e.target.value;
                        setObjectDrafts((prev) => ({
                          ...prev,
                          [propKey]: txt,
                        }));
                        try {
                          const parsed: unknown = JSON.parse(txt);
                          setObjectErrors((prev) => {
                            const copy = { ...prev };
                            delete copy[propKey];
                            return copy;
                          });
                          updateConfigField(propKey, parsed);
                        } catch {
                          setObjectErrors((prev) => ({
                            ...prev,
                            [propKey]: tx("无效 JSON", "Invalid JSON"),
                          }));
                        }
                      }}
                      className="font-mono-tech text-xs"
                    />
                    {objectErrors[propKey] && (
                      <div className="text-[10px] text-red-600 dark:text-red-400 mt-0.5">
                        {objectErrors[propKey]}
                      </div>
                    )}
                  </div>
                );
              }

              const isMultiline =
                propKey === "sql" || propKey === "instruction";
              return (
                <div key={propKey}>
                  <label className="block font-medium mb-1">
                    {fieldLabel}
                    {isRequired && <span className="text-xblue ml-0.5">*</span>}
                  </label>
                  {isMultiline ? (
                    <Textarea
                      data-testid={`config-field-${propKey}`}
                      rows={3}
                      value={typeof val === "string" ? val : ""}
                      disabled={!canEdit}
                      onFocus={() => setFocusedFieldKey(propKey)}
                      onChange={(e) =>
                        updateConfigField(propKey, e.target.value)
                      }
                      placeholder={isZh ? (propSpec.description ?? "") : propKey}
                      className="font-mono-tech text-xs"
                    />
                  ) : (
                    <Input
                      data-testid={`config-field-${propKey}`}
                      value={typeof val === "string" ? val : ""}
                      disabled={!canEdit}
                      onFocus={() => setFocusedFieldKey(propKey)}
                      onChange={(e) =>
                        updateConfigField(propKey, e.target.value)
                      }
                      placeholder={isZh ? (propSpec.description ?? "") : propKey}
                      className="h-8 font-mono-tech text-xs"
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Ancestor Output Template Helper */}
      <div
        className="rounded-md border border-border bg-muted/30 p-2.5 space-y-2"
        data-testid="ancestor-template-helper"
      >
        <div className="flex items-center gap-1 text-[11px] font-medium">
          <Sparkles className="h-3 w-3 text-xblue" />
          {tx("上游参数占位符", "Upstream Placeholders")}
        </div>
        {ancestors.length > 0 ? (
          <div className="space-y-1.5">
            {ancestors.map((anc) => {
              const fields = suggestedOutputPathsForOperator(anc.kind);
              return (
                <div key={anc.id} className="space-y-1">
                  <div className="font-mono-tech text-[10px] text-muted-foreground">
                    {anc.id} ({anc.kind})
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {fields.map((f) => {
                      const token = `{{ nodes.${anc.id}.output.${f} }}`;
                      return (
                        <button
                          key={token}
                          type="button"
                          disabled={!canEdit}
                          onClick={() => insertTemplatePlaceholder(token)}
                          className="rounded-md border border-border bg-card px-1.5 py-0.5 font-mono-tech text-[10px] hover:border-xblue cursor-pointer disabled:opacity-50"
                        >
                          {token}
                        </button>
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="text-[10px] text-muted-foreground">
            {tx("根节点上下文变量:", "Root context variables:")}
          </div>
        )}

        <div className="flex flex-wrap gap-1 pt-1 border-t border-border/60">
          {[
            "{{ trigger.payload }}",
            "{{ run.id }}",
            "{{ run.environment }}",
            "{{ flow.version }}",
          ].map((ctxToken) => (
            <button
              key={ctxToken}
              type="button"
              disabled={!canEdit}
              onClick={() => insertTemplatePlaceholder(ctxToken)}
              className="rounded-md border border-border bg-card px-1.5 py-0.5 font-mono-tech text-[10px] text-muted-foreground hover:text-foreground hover:border-xblue cursor-pointer disabled:opacity-50"
            >
              {ctxToken}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
