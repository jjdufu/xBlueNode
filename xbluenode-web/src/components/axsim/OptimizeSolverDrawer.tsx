import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  BookmarkPlus,
  CheckCircle2,
  GitMerge,
  History,
  Play,
  Plus,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import {
  axsimApi,
  type AxSimAction,
  type OptimizeDirection,
  type OptimizeSolveRequest,
  type OptimizeSolveResponse,
  type OptimizeVariableDomain,
  type SandboxGraphNode,
  type ScenarioRecord,
  type SimGoalConstraint,
  type SimOptimizationRecord,
} from "@/lib/api/axsim";
import type {
  InterventionMode,
  OptimizeSolverKind,
  OptimizeStatus,
  SimThresholdOp,
} from "@/lib/api/enums";
import {
  Badge,
  Button,
  Card,
  Drawer,
  Input,
  NumberInput,
  SegmentedControl,
  Select,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import {
  OPTIMIZE_DIRECTIONS,
  OPTIMIZE_SOLVER_KINDS,
  translateV7SimFlowEnum,
} from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";

export interface OptimizeSolverDrawerProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly sandboxId: string;
  readonly nodes: SandboxGraphNode[];
  readonly onScenarioCreated: (scenario: ScenarioRecord) => void;
  readonly onOpenPartialMerge?: (scenario: ScenarioRecord) => void;
}

type TargetScope = "NODE" | "TYPE";

interface VariableDraft {
  readonly id: string;
  target_node_id: string;
  metric_key: string;
  mode: InterventionMode;
  min_value: number;
  max_value: number;
  step_size: number;
  at_step: number;
}

interface ConstraintDraft {
  readonly id: string;
  name: string;
  scope: TargetScope;
  target_node_id: string;
  target_type_name: string;
  metric_key: string;
  op: SimThresholdOp;
  threshold: number;
}

const THRESHOLD_OPS: readonly SimThresholdOp[] = ["GTE", "GT", "LTE", "LT"];
const INTERVENTION_MODES: readonly InterventionMode[] = [
  "ABSOLUTE",
  "ADD",
  "RATIO",
];

function createVariableDraft(nodes: SandboxGraphNode[]): VariableDraft {
  const first = nodes[0];
  const metricKeys = first ? Object.keys(first.metrics ?? {}) : [];
  const metricKey = metricKeys[0] ?? "output";
  const current =
    first && typeof first.metrics?.[metricKey] === "number"
      ? first.metrics[metricKey]
      : 100;
  return {
    id: `var-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    target_node_id: first?.id ?? "",
    metric_key: metricKey,
    mode: "ABSOLUTE",
    min_value: Number((current * 0.5).toFixed(2)),
    max_value: Number((current * 1.5).toFixed(2)),
    step_size: 1,
    at_step: 0,
  };
}

function createConstraintDraft(nodes: SandboxGraphNode[]): ConstraintDraft {
  const first = nodes[0];
  const metricKeys = first ? Object.keys(first.metrics ?? {}) : [];
  return {
    id: `cst-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    name: "",
    scope: "NODE",
    target_node_id: first?.id ?? "",
    target_type_name: first?.type_name ?? "",
    metric_key: metricKeys[0] ?? "inventory",
    op: "GTE",
    threshold: 50,
  };
}

function optimizeStatusVariant(
  status: OptimizeStatus
): "success" | "warning" | "danger" | "xblue" | "neutral" {
  switch (status) {
    case "OPTIMAL":
    case "FEASIBLE":
      return "success";
    case "TIMEOUT":
    case "PENDING":
      return "warning";
    case "RUNNING":
      return "xblue";
    case "INFEASIBLE":
    case "FAILED":
      return "danger";
  }
}

function readBoolDiag(
  diag: Record<string, unknown>,
  key: string
): boolean | null {
  const raw = diag[key];
  return typeof raw === "boolean" ? raw : null;
}

function readNumDiag(diag: Record<string, unknown>, key: string): number {
  const raw = diag[key];
  return typeof raw === "number" && Number.isFinite(raw) ? raw : 0;
}

export function OptimizeSolverDrawer({
  open,
  onClose,
  sandboxId,
  nodes,
  onScenarioCreated,
  onOpenPartialMerge,
}: OptimizeSolverDrawerProps) {
  const { tx, locale, tEnum, fmtNum, fmtTime } = useI18n();
  const { can } = usePrincipal();
  const canSimRun = can("SIM_RUN");

  const nodeMap = useMemo(() => {
    const map = new Map<string, SandboxGraphNode>();
    for (const n of nodes) map.set(n.id, n);
    return map;
  }, [nodes]);

  const typeNames = useMemo(
    () => Array.from(new Set(nodes.map((n) => n.type_name).filter(Boolean))),
    [nodes]
  );

  const allMetricKeys = useMemo(() => {
    const keys = new Set<string>();
    for (const n of nodes) {
      for (const k of Object.keys(n.metrics ?? {})) keys.add(k);
    }
    return Array.from(keys);
  }, [nodes]);

  // Form state
  const [planName, setPlanName] = useState("opt-plan");
  const [solverKind, setSolverKind] =
    useState<OptimizeSolverKind>("ORTOOLS_CPSAT");
  const [objScope, setObjScope] = useState<TargetScope>("NODE");
  const [objNodeId, setObjNodeId] = useState<string>("");
  const [objTypeName, setObjTypeName] = useState<string>("");
  const [objMetric, setObjMetric] = useState<string>("output");
  const [direction, setDirection] = useState<OptimizeDirection>("MAXIMIZE");

  const [variables, setVariables] = useState<VariableDraft[]>([]);
  const [constraints, setConstraints] = useState<ConstraintDraft[]>([]);
  const [timeLimitSec, setTimeLimitSec] = useState<number>(30);
  const [numWorkers, setNumWorkers] = useState<number>(4);
  const [randomSeed, setRandomSeed] = useState<number>(42);

  // Execution & history state
  const [running, setRunning] = useState(false);
  const [savingScenario, setSavingScenario] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [result, setResult] = useState<OptimizeSolveResponse | null>(null);
  const [savedScenario, setSavedScenario] = useState<ScenarioRecord | null>(
    null
  );
  const [history, setHistory] = useState<SimOptimizationRecord[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);

  // Sync defaults when nodes arrive
  useEffect(() => {
    if (nodes.length === 0) return;
    const first = nodes[0];
    const firstMetrics = Object.keys(first.metrics ?? {});
    setObjNodeId((prev) =>
      prev && nodes.some((n) => n.id === prev) ? prev : first.id
    );
    setObjTypeName((prev) =>
      prev && typeNames.includes(prev) ? prev : (first.type_name ?? "")
    );
    setObjMetric((prev) =>
      prev.trim().length > 0 ? prev : (firstMetrics[0] ?? "output")
    );
    setVariables((prev) =>
      prev.length > 0 ? prev : [createVariableDraft(nodes)]
    );
  }, [nodes, typeNames]);

  const loadHistory = useCallback(async () => {
    if (!sandboxId) return;
    setHistoryLoading(true);
    try {
      const res = await axsimApi.listOptimizations(sandboxId, 20);
      setHistory(Array.isArray(res?.items) ? res.items : []);
    } catch {
      // Ignore history load error if offline
    } finally {
      setHistoryLoading(false);
    }
  }, [sandboxId]);

  useEffect(() => {
    if (!open || !sandboxId) return;
    setErrorMsg(null);
    void loadHistory();
  }, [loadHistory, open, sandboxId]);

  const updateVariable = (id: string, patch: Partial<VariableDraft>) => {
    setVariables((prev) =>
      prev.map((row) => {
        if (row.id !== id) return row;
        const next = { ...row, ...patch };
        if (patch.target_node_id) {
          const target = nodeMap.get(patch.target_node_id);
          const keys = target ? Object.keys(target.metrics ?? {}) : [];
          if (keys.length > 0 && !keys.includes(next.metric_key)) {
            next.metric_key = keys[0];
          }
        }
        return next;
      })
    );
  };

  const updateConstraint = (id: string, patch: Partial<ConstraintDraft>) => {
    setConstraints((prev) =>
      prev.map((row) => (row.id === id ? { ...row, ...patch } : row))
    );
  };

  const buildConstraintsPayload = (): SimGoalConstraint[] =>
    constraints
      .filter((c) => c.metric_key.trim().length > 0)
      .map((c) => ({
        id: c.id,
        name: c.name.trim() || `${c.metric_key}_${c.op}_${c.threshold}`,
        target_node_id: c.scope === "NODE" ? c.target_node_id || null : null,
        target_type_name:
          c.scope === "TYPE" ? c.target_type_name || null : null,
        metric_key: c.metric_key.trim(),
        op: c.op,
        threshold: c.threshold,
      }));

  const handleRunOptimize = async () => {
    if (!canSimRun || !sandboxId) return;
    if (!objMetric.trim()) {
      setErrorMsg(tx("请指定目标指标名称", "Target metric is required"));
      return;
    }
    const validVars: OptimizeVariableDomain[] = [];
    for (const v of variables) {
      if (!v.target_node_id || !v.metric_key.trim()) continue;
      if (v.max_value < v.min_value) {
        setErrorMsg(
          tx("动作变量上界不得小于下界", "Variable upper bound must exceed lower bound")
        );
        return;
      }
      validVars.push({
        target_node_id: v.target_node_id,
        metric_key: v.metric_key.trim(),
        mode: v.mode,
        min_value: v.min_value,
        max_value: v.max_value,
        step_size: v.step_size > 0 ? v.step_size : null,
        at_step: Math.max(0, Math.trunc(v.at_step)),
      });
    }

    const req: OptimizeSolveRequest = {
      name: planName.trim() || `opt-${Date.now().toString(36)}`,
      solver_kind: solverKind,
      objective: {
        target_node_id: objScope === "NODE" ? objNodeId || null : null,
        target_type_name: objScope === "TYPE" ? objTypeName || null : null,
        metric_key: objMetric.trim(),
        direction,
      },
      variables: validVars,
      constraints: buildConstraintsPayload(),
      solver_payload: {},
      time_limit_sec: Math.max(1, timeLimitSec),
      num_workers: Math.max(1, Math.trunc(numWorkers)),
      random_seed: Math.max(0, Math.trunc(randomSeed)),
    };

    setRunning(true);
    setErrorMsg(null);
    setSavedScenario(null);
    try {
      const resp = await axsimApi.optimizeSandbox(sandboxId, req);
      setResult(resp);
      void loadHistory();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  const handleSelectHistory = (rec: SimOptimizationRecord) => {
    const verifiedFlag = readBoolDiag(
      rec.diagnostics_json ?? {},
      "verified_by_forward_kernel"
    );
    const breachCount = readNumDiag(
      rec.diagnostics_json ?? {},
      "residual_breaches_count"
    );
    const syntheticBreaches = Array.from({ length: breachCount }, (_, idx) => ({
      constraint_id: `breach-${idx + 1}`,
      breached: true,
      status: "IMMEDIATE_BREACH_UNAVOIDABLE_BY_LAG" as const,
    }));
    setResult({
      optimization_id: rec.id,
      linked_scenario_id: rec.linked_scenario_id ?? null,
      status: rec.status,
      objective_value: rec.objective_value ?? null,
      optimality_gap: rec.optimality_gap ?? null,
      proposed_actions: Array.isArray(rec.proposed_actions)
        ? rec.proposed_actions
        : [],
      binding_constraints: [],
      shadow_prices: {},
      verified_by_forward_kernel: verifiedFlag ?? false,
      residual_breaches: syntheticBreaches,
      diagnostics_json: rec.diagnostics_json ?? {},
      duration_ms: rec.duration_ms,
    });
    setSavedScenario(null);
  };

  const handleSaveToScenario = async () => {
    if (!result || !sandboxId) return;
    setSavingScenario(true);
    setErrorMsg(null);
    try {
      let scenario: ScenarioRecord | null = null;
      if (result.linked_scenario_id) {
        try {
          scenario = await axsimApi.getScenario(result.linked_scenario_id);
        } catch {
          scenario = null;
        }
      }
      if (!scenario) {
        const actions: AxSimAction[] = result.proposed_actions ?? [];
        const goalConstraints = buildConstraintsPayload();
        scenario = await axsimApi.createScenario(sandboxId, {
          name: `${planName.trim() || "opt"}-${new Date()
            .toISOString()
            .slice(11, 19)
            .replace(/:/g, "")}`,
          description: tx(
            `自动寻优生成方案（${translateV7SimFlowEnum(solverKind, locale)}）`,
            `Generated by optimizer (${translateV7SimFlowEnum(solverKind, locale)})`
          ),
          actions,
          goal_constraints:
            goalConstraints.length > 0 ? goalConstraints : undefined,
          params: {
            mode:
              goalConstraints.length > 0 ||
              actions.some((a) => (a.at_step ?? 0) > 0)
                ? "STEPPED"
                : "STEADY",
          },
        });
      }
      setSavedScenario(scenario);
      onScenarioCreated(scenario);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingScenario(false);
    }
  };

  const shadowEntries = useMemo(
    () => Object.entries(result?.shadow_prices ?? {}),
    [result?.shadow_prices]
  );

  const residualCount = result?.residual_breaches?.length ?? 0;

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-2xl"
      testId="axsim-optimize-drawer"
      closeTestId="axsim-optimize-close"
      title={
        <>
          <SlidersHorizontal className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("自动寻优求解", "Prescriptive Optimizer")}</span>
        </>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          {result && (
            <Button
              type="button"
              variant="outline"
              disabled={savingScenario}
              onClick={() => void handleSaveToScenario()}
              data-testid="axsim-optimize-to-scenario"
            >
              <BookmarkPlus className="h-3.5 w-3.5" />
              {savingScenario
                ? tx("转存中…", "Saving…")
                : tx("转存方案", "Save Scenario")}
            </Button>
          )}
          {savedScenario && onOpenPartialMerge && (
            <Button
              type="button"
              variant="outline"
              onClick={() => onOpenPartialMerge(savedScenario)}
              data-testid="axsim-optimize-partial-merge"
            >
              <GitMerge className="h-3.5 w-3.5 text-xblue" />
              {tx("部分合并", "Partial Merge")}
            </Button>
          )}
          <Button
            type="button"
            disabled={!canSimRun || running || !sandboxId}
            onClick={() => void handleRunOptimize()}
            data-testid="axsim-optimize-run"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("求解中…", "Solving…") : tx("开始求解", "Solve")}
          </Button>
        </>
      }
    >
      <div className="space-y-4">
        {errorMsg && (
          <div
            data-testid="axsim-optimize-error"
            className="rounded-md border border-[var(--status-err-border)] bg-[var(--status-err-bg)] px-3 py-2 text-xs text-[var(--status-err-fg)]"
          >
            {errorMsg}
          </div>
        )}

        {/* Basic Settings */}
        <Card className="p-3.5 space-y-3">
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="text-[11px] font-medium text-muted-foreground">
                {tx("方案名称", "Plan Name")}
              </label>
              <Input
                value={planName}
                onChange={(e) => setPlanName(e.target.value)}
                placeholder="opt-supply-plan"
                data-testid="axsim-optimize-name-input"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] font-medium text-muted-foreground">
                {tx("求解策略", "Solver Strategy")}
              </label>
              <Select
                value={solverKind}
                onChange={(e) =>
                  setSolverKind(e.target.value as OptimizeSolverKind)
                }
                className="w-full"
                data-testid="axsim-optimize-solver-select"
              >
                {OPTIMIZE_SOLVER_KINDS.map((kind) => (
                  <option key={kind} value={kind}>
                    {translateV7SimFlowEnum(kind, locale)}
                  </option>
                ))}
              </Select>
            </div>
          </div>

          {/* Objective Specification */}
          <div className="pt-2 border-t border-border-subtle space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-semibold">
                {tx("目标指标", "Objective")}
              </span>
              <SegmentedControl
                value={objScope}
                onChange={setObjScope}
                items={[
                  { key: "NODE", label: tx("指定节点", "Node") },
                  { key: "TYPE", label: tx("节点类型", "Type") },
                ]}
              />
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {objScope === "NODE"
                    ? tx("目标节点", "Target Node")
                    : tx("目标类型", "Target Type")}
                </label>
                {objScope === "NODE" ? (
                  <Select
                    value={objNodeId}
                    onChange={(e) => setObjNodeId(e.target.value)}
                    className="w-full"
                    data-testid="axsim-optimize-objective-node"
                  >
                    {nodes.length === 0 && (
                      <option value="">{tx("无可选节点", "No nodes")}</option>
                    )}
                    {nodes.map((n) => (
                      <option key={n.id} value={n.id}>
                        [{n.type_name}] {n.title}
                      </option>
                    ))}
                  </Select>
                ) : (
                  <Select
                    value={objTypeName}
                    onChange={(e) => setObjTypeName(e.target.value)}
                    className="w-full"
                    data-testid="axsim-optimize-objective-type"
                  >
                    {typeNames.length === 0 && (
                      <option value="">{tx("无可选类型", "No types")}</option>
                    )}
                    {typeNames.map((t) => (
                      <option key={t} value={t}>
                        {t}
                      </option>
                    ))}
                  </Select>
                )}
              </div>

              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("指标名", "Metric")}
                </label>
                <Input
                  list="axsim-optimize-metric-list"
                  value={objMetric}
                  onChange={(e) => setObjMetric(e.target.value)}
                  placeholder="output"
                  className="font-mono-tech"
                  data-testid="axsim-optimize-objective-metric"
                />
                <datalist id="axsim-optimize-metric-list">
                  {allMetricKeys.map((k) => (
                    <option key={k} value={k} />
                  ))}
                </datalist>
              </div>

              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  {tx("优化方向", "Direction")}
                </label>
                <Select
                  value={direction}
                  onChange={(e) =>
                    setDirection(e.target.value as OptimizeDirection)
                  }
                  className="w-full"
                  data-testid="axsim-optimize-direction-select"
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
        </Card>

        {/* Adjustable Action Variables */}
        <Card className="p-3.5 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold">
              {tx("可调动作变量", "Decision Variables")} ({variables.length})
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() =>
                setVariables((prev) => [...prev, createVariableDraft(nodes)])
              }
              data-testid="axsim-optimize-add-variable"
            >
              <Plus className="h-3 w-3" />
              {tx("添加变量", "Add Variable")}
            </Button>
          </div>

          {variables.length === 0 ? (
            <div className="text-[11px] text-muted-foreground">
              {tx("暂无可调变量", "No decision variables")}
            </div>
          ) : (
            <div className="space-y-2">
              {variables.map((v, idx) => (
                <div
                  key={v.id}
                  data-testid={`axsim-optimize-var-row-${idx}`}
                  className="rounded-md border border-border-subtle bg-muted/20 p-2.5 space-y-2"
                >
                  <div className="grid grid-cols-1 sm:grid-cols-12 gap-2 items-end">
                    <div className="sm:col-span-5 space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("节点", "Node")}
                      </label>
                      <Select
                        value={v.target_node_id}
                        onChange={(e) =>
                          updateVariable(v.id, {
                            target_node_id: e.target.value,
                          })
                        }
                        className="w-full"
                      >
                        {nodes.length === 0 && (
                          <option value="">{tx("无可选节点", "No nodes")}</option>
                        )}
                        {nodes.map((n) => (
                          <option key={n.id} value={n.id}>
                            [{n.type_name}] {n.title}
                          </option>
                        ))}
                      </Select>
                    </div>
                    <div className="sm:col-span-3 space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("指标", "Metric")}
                      </label>
                      <Input
                        list="axsim-optimize-metric-list"
                        value={v.metric_key}
                        onChange={(e) =>
                          updateVariable(v.id, { metric_key: e.target.value })
                        }
                        className="font-mono-tech"
                      />
                    </div>
                    <div className="sm:col-span-3 space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("方式", "Mode")}
                      </label>
                      <Select
                        value={v.mode}
                        onChange={(e) =>
                          updateVariable(v.id, {
                            mode: e.target.value as InterventionMode,
                          })
                        }
                        className="w-full"
                      >
                        {INTERVENTION_MODES.map((m) => (
                          <option key={m} value={m}>
                            {tEnum(m)}
                          </option>
                        ))}
                      </Select>
                    </div>
                    <div className="sm:col-span-1 flex justify-end">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-8 w-8 p-0 text-muted-foreground hover:text-red-500"
                        onClick={() =>
                          setVariables((prev) =>
                            prev.filter((item) => item.id !== v.id)
                          )
                        }
                        data-testid={`axsim-optimize-remove-variable-${idx}`}
                        aria-label={tx("移除变量", "Remove variable")}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>

                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("下界", "Min")}
                      </label>
                      <NumberInput
                        value={v.min_value}
                        step={1}
                        onChange={(num) =>
                          updateVariable(v.id, { min_value: num })
                        }
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("上界", "Max")}
                      </label>
                      <NumberInput
                        value={v.max_value}
                        step={1}
                        onChange={(num) =>
                          updateVariable(v.id, { max_value: num })
                        }
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("步长", "Step")}
                      </label>
                      <NumberInput
                        value={v.step_size}
                        min={0}
                        step={0.5}
                        onChange={(num) =>
                          updateVariable(v.id, { step_size: num })
                        }
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-[10px] text-muted-foreground">
                        {tx("生效步", "At Step")}
                      </label>
                      <NumberInput
                        value={v.at_step}
                        min={0}
                        max={104}
                        step={1}
                        onChange={(num) =>
                          updateVariable(v.id, { at_step: Math.trunc(num) })
                        }
                      />
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card>

        {/* Redline Constraints */}
        <Card className="p-3.5 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold">
              {tx("红线约束", "Redline Constraints")} ({constraints.length})
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() =>
                setConstraints((prev) => [
                  ...prev,
                  createConstraintDraft(nodes),
                ])
              }
              data-testid="axsim-optimize-add-constraint"
            >
              <Plus className="h-3 w-3" />
              {tx("添加红线", "Add Redline")}
            </Button>
          </div>

          {constraints.length === 0 ? (
            <div className="text-[11px] text-muted-foreground">
              {tx("未绑定红线约束", "No redline constraints")}
            </div>
          ) : (
            <div className="space-y-2">
              {constraints.map((c, idx) => (
                <div
                  key={c.id}
                  data-testid={`axsim-optimize-constraint-row-${idx}`}
                  className="rounded-md border border-border-subtle bg-muted/20 p-2.5 grid grid-cols-1 sm:grid-cols-12 gap-2 items-end"
                >
                  <div className="sm:col-span-4 space-y-1">
                    <label className="text-[10px] text-muted-foreground">
                      {tx("目标节点", "Node")}
                    </label>
                    <Select
                      value={c.target_node_id}
                      onChange={(e) =>
                        updateConstraint(c.id, {
                          scope: "NODE",
                          target_node_id: e.target.value,
                        })
                      }
                      className="w-full"
                    >
                      {nodes.length === 0 && (
                        <option value="">{tx("无可选节点", "No nodes")}</option>
                      )}
                      {nodes.map((n) => (
                        <option key={n.id} value={n.id}>
                          [{n.type_name}] {n.title}
                        </option>
                      ))}
                    </Select>
                  </div>
                  <div className="sm:col-span-3 space-y-1">
                    <label className="text-[10px] text-muted-foreground">
                      {tx("指标", "Metric")}
                    </label>
                    <Input
                      list="axsim-optimize-metric-list"
                      value={c.metric_key}
                      onChange={(e) =>
                        updateConstraint(c.id, { metric_key: e.target.value })
                      }
                      className="font-mono-tech"
                    />
                  </div>
                  <div className="sm:col-span-2 space-y-1">
                    <label className="text-[10px] text-muted-foreground">
                      {tx("条件", "Op")}
                    </label>
                    <Select
                      value={c.op}
                      onChange={(e) =>
                        updateConstraint(c.id, {
                          op: e.target.value as SimThresholdOp,
                        })
                      }
                      className="w-full"
                    >
                      {THRESHOLD_OPS.map((op) => (
                        <option key={op} value={op}>
                          {tEnum(op)}
                        </option>
                      ))}
                    </Select>
                  </div>
                  <div className="sm:col-span-2 space-y-1">
                    <label className="text-[10px] text-muted-foreground">
                      {tx("阈值", "Threshold")}
                    </label>
                    <NumberInput
                      value={c.threshold}
                      step={5}
                      onChange={(num) =>
                        updateConstraint(c.id, { threshold: num })
                      }
                    />
                  </div>
                  <div className="sm:col-span-1 flex justify-end">
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-8 w-8 p-0 text-muted-foreground hover:text-red-500"
                      onClick={() =>
                        setConstraints((prev) =>
                          prev.filter((item) => item.id !== c.id)
                        )
                      }
                      data-testid={`axsim-optimize-remove-constraint-${idx}`}
                      aria-label={tx("移除红线", "Remove constraint")}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}

          {/* Solver Runtime Params */}
          <details className="pt-2 border-t border-border-subtle">
            <summary className="cursor-pointer text-[11px] font-medium text-muted-foreground select-none">
              {tx("求解限时与种子", "Time Limit & Seed")}
            </summary>
            <div className="grid grid-cols-3 gap-2 pt-2">
              <div className="space-y-1">
                <label className="text-[10px] text-muted-foreground">
                  {tx("限时 (秒)", "Time Limit (s)")}
                </label>
                <NumberInput
                  value={timeLimitSec}
                  min={1}
                  max={300}
                  step={5}
                  onChange={setTimeLimitSec}
                />
              </div>
              <div className="space-y-1">
                <label className="text-[10px] text-muted-foreground">
                  {tx("线程数", "Workers")}
                </label>
                <NumberInput
                  value={numWorkers}
                  min={1}
                  max={32}
                  step={1}
                  onChange={(n) => setNumWorkers(Math.trunc(n))}
                />
              </div>
              <div className="space-y-1">
                <label className="text-[10px] text-muted-foreground">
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
          </details>
        </Card>

        {/* Solve Output */}
        {result && (
          <Card className="p-3.5 space-y-3" data-testid="axsim-optimize-result">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-2.5">
              <div className="flex flex-wrap items-center gap-2">
                <Badge
                  variant={optimizeStatusVariant(result.status)}
                  data-testid="axsim-optimize-status-badge"
                >
                  {translateV7SimFlowEnum(result.status, locale)}
                </Badge>
                <Badge
                  variant={
                    result.verified_by_forward_kernel && residualCount === 0
                      ? "success"
                      : "warning"
                  }
                  className="gap-1"
                  data-testid="axsim-optimize-verify-badge"
                >
                  {result.verified_by_forward_kernel && residualCount === 0 ? (
                    <CheckCircle2 className="h-3 w-3" />
                  ) : (
                    <AlertTriangle className="h-3 w-3" />
                  )}
                  {result.verified_by_forward_kernel && residualCount === 0
                    ? tx(
                        `前向复核通过 · ${residualCount} 违约`,
                        `Forward Verified · ${residualCount} breaches`
                      )
                    : tx(
                        `前向复核告警 · ${residualCount} 违约`,
                        `Forward Alert · ${residualCount} breaches`
                      )}
                </Badge>
              </div>
              <span className="font-mono-tech text-[11px] text-muted-foreground tabular-nums">
                {fmtNum(result.duration_ms, 0)} ms
              </span>
            </div>

            <div className="grid grid-cols-3 gap-2.5">
              <div className="rounded-md border border-border-subtle bg-muted/25 p-2.5">
                <div className="text-[10px] text-muted-foreground">
                  {tx("目标最优值", "Objective Value")}
                </div>
                <div className="font-mono-tech text-sm font-semibold tabular-nums mt-0.5">
                  {result.objective_value !== null &&
                  result.objective_value !== undefined
                    ? fmtNum(result.objective_value, 4)
                    : "-"}
                </div>
              </div>
              <div className="rounded-md border border-border-subtle bg-muted/25 p-2.5">
                <div className="text-[10px] text-muted-foreground">
                  {tx("最优间隙", "Optimality Gap")}
                </div>
                <div className="font-mono-tech text-sm font-semibold tabular-nums mt-0.5">
                  {result.optimality_gap !== null &&
                  result.optimality_gap !== undefined
                    ? `${fmtNum(result.optimality_gap * 100, 2)}%`
                    : "-"}
                </div>
              </div>
              <div className="rounded-md border border-border-subtle bg-muted/25 p-2.5">
                <div className="text-[10px] text-muted-foreground">
                  {tx("候选动作数", "Proposed Actions")}
                </div>
                <div className="font-mono-tech text-sm font-semibold tabular-nums mt-0.5">
                  {result.proposed_actions.length}
                </div>
              </div>
            </div>

            {savedScenario && (
              <div
                data-testid="axsim-optimize-saved-banner"
                className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-xblue/40 bg-xblue-soft px-3 py-2 text-xs text-xblue"
              >
                <span>
                  {tx(
                    `已关联推演方案：${savedScenario.name}`,
                    `Linked Scenario: ${savedScenario.name}`
                  )}
                </span>
                {onOpenPartialMerge && (
                  <button
                    type="button"
                    onClick={() => onOpenPartialMerge(savedScenario)}
                    className="underline font-semibold cursor-pointer"
                  >
                    {tx("部分合并", "Partial Merge")}
                  </button>
                )}
              </div>
            )}

            {/* Binding Constraints & Shadow Prices */}
            {(result.binding_constraints.length > 0 ||
              shadowEntries.length > 0) && (
              <div className="space-y-1.5">
                <div className="text-[11px] font-semibold">
                  {tx("紧约束与影子价格", "Binding Constraints & Shadow Prices")}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {result.binding_constraints.map((bc) => (
                    <Badge key={bc} variant="outline" className="font-mono-tech">
                      {bc}
                    </Badge>
                  ))}
                  {shadowEntries.map(([key, price]) => (
                    <Badge key={key} variant="xblue" className="font-mono-tech">
                      {key}: {fmtNum(price, 4)}
                    </Badge>
                  ))}
                </div>
              </div>
            )}

            {/* Residual Breaches */}
            {residualCount > 0 && (
              <div className="rounded-md border border-[var(--status-warn-border)] bg-[var(--status-warn-bg)] p-2.5 space-y-1 text-[11px] text-[var(--status-warn-fg)]">
                <div className="font-semibold">
                  {tx("前向内核残余违约", "Residual Forward Breaches")}
                </div>
                {result.residual_breaches.map((b) => (
                  <div key={b.constraint_id} className="font-mono-tech">
                    {b.constraint_name ?? b.constraint_id}
                    {b.breach_step !== null && b.breach_step !== undefined
                      ? ` · t=${b.breach_step}`
                      : ""}
                    {b.breach_value !== null && b.breach_value !== undefined
                      ? ` · val=${fmtNum(b.breach_value, 2)}`
                      : ""}
                  </div>
                ))}
              </div>
            )}

            {/* Proposed Actions Table */}
            <div className="space-y-1.5">
              <div className="text-[11px] font-semibold">
                {tx("候选干预动作清单", "Proposed Actions")}
              </div>
              {result.proposed_actions.length === 0 ? (
                <div className="text-[11px] text-muted-foreground">
                  {tx("无可行干预动作", "No proposed actions")}
                </div>
              ) : (
                <div
                  className="overflow-x-auto rounded-md border border-border-subtle"
                  data-testid="axsim-optimize-actions-table"
                >
                  <table className="w-full text-left text-[11px]">
                    <thead className="bg-muted/40 text-muted-foreground border-b border-border-subtle">
                      <tr>
                        <th className="px-2.5 py-1.5 font-medium">
                          {tx("节点", "Node")}
                        </th>
                        <th className="px-2.5 py-1.5 font-medium">
                          {tx("指标", "Metric")}
                        </th>
                        <th className="px-2.5 py-1.5 font-medium">
                          {tx("方式", "Mode")}
                        </th>
                        <th className="px-2.5 py-1.5 font-medium text-right">
                          {tx("建议值", "Value")}
                        </th>
                        <th className="px-2.5 py-1.5 font-medium text-right">
                          {tx("步次", "Step")}
                        </th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-border-subtle">
                      {result.proposed_actions.map((act, idx) => {
                        const node = nodeMap.get(act.target_node_id);
                        return (
                          <tr
                            key={`${act.target_node_id}-${act.metric_key}-${idx}`}
                          >
                            <td className="px-2.5 py-1.5 font-medium">
                              {node
                                ? `[${node.type_name}] ${node.title}`
                                : act.target_node_id}
                            </td>
                            <td className="px-2.5 py-1.5 font-mono-tech">
                              {act.metric_key}
                            </td>
                            <td className="px-2.5 py-1.5">
                              {tEnum(act.mode ?? "ABSOLUTE")}
                            </td>
                            <td className="px-2.5 py-1.5 text-right font-mono-tech font-semibold tabular-nums text-xblue">
                              {act.value !== null && act.value !== undefined
                                ? fmtNum(act.value, 4)
                                : act.delta_ratio !== null &&
                                    act.delta_ratio !== undefined
                                  ? `${fmtNum(act.delta_ratio * 100, 1)}%`
                                  : "-"}
                            </td>
                            <td className="px-2.5 py-1.5 text-right font-mono-tech tabular-nums">
                              {act.at_step ?? 0}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </Card>
        )}

        {/* Optimization History */}
        <Card className="p-3.5 space-y-2" data-testid="axsim-optimize-history">
          <div className="flex items-center justify-between text-xs font-semibold">
            <span className="inline-flex items-center gap-1.5">
              <History className="h-3.5 w-3.5 text-muted-foreground" />
              {tx("历史寻优记录", "Optimization History")} ({history.length})
            </span>
            {historyLoading && (
              <span className="text-[11px] font-normal text-muted-foreground">
                {tx("加载中…", "Loading…")}
              </span>
            )}
          </div>
          {history.length === 0 ? (
            <div className="text-[11px] text-muted-foreground">
              {tx("暂无寻优记录", "No optimization runs")}
            </div>
          ) : (
            <div className="space-y-1.5 max-h-44 overflow-y-auto">
              {history.map((rec) => (
                <button
                  key={rec.id}
                  type="button"
                  onClick={() => handleSelectHistory(rec)}
                  className="w-full flex items-center justify-between gap-2 rounded-md border border-border-subtle bg-background px-2.5 py-1.5 text-left text-[11px] hover:border-xblue hover:bg-hover-bg transition-colors cursor-pointer"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <Badge variant={optimizeStatusVariant(rec.status)}>
                      {translateV7SimFlowEnum(rec.status, locale)}
                    </Badge>
                    <span className="font-medium truncate">{rec.name}</span>
                    <Badge variant="outline">
                      {translateV7SimFlowEnum(rec.solver_kind, locale)}
                    </Badge>
                  </div>
                  <div className="flex items-center gap-2 font-mono-tech text-muted-foreground shrink-0">
                    {rec.objective_value !== null &&
                      rec.objective_value !== undefined && (
                        <span className="text-foreground font-medium">
                          {fmtNum(rec.objective_value, 2)}
                        </span>
                      )}
                    <span>{fmtTime(rec.created_at, true)}</span>
                  </div>
                </button>
              ))}
            </div>
          )}
        </Card>
      </div>
    </Drawer>
  );
}
