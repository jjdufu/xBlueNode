import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, GitMerge, Lock, Send } from "lucide-react";
import {
  axsimApi,
  type DecisionRecord,
  type SandboxGraphNode,
  type ScenarioRecord,
} from "@/lib/api/axsim";
import type { FlowRecord } from "@/lib/api/axflow";
import {
  Badge,
  Button,
  Input,
  Modal,
  Select,
  Switch,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";

export interface PartialMergeModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly scenario: ScenarioRecord;
  readonly nodes: SandboxGraphNode[];
  readonly flows: FlowRecord[];
  readonly schemaDrifted: boolean;
  readonly defaultTitle: string;
  readonly defaultTolerance: string;
  readonly defaultFlowId: string;
  readonly onCreated: (decision: DecisionRecord) => void;
}

const PROTECTED_STATE_VALUES = new Set([
  "FROZEN",
  "LOCKED",
  "RETIRED",
  "SUSPENDED",
  "SEALED",
]);

function readLockedState(node: SandboxGraphNode): string | null {
  const raw =
    node.properties?.state ??
    node.properties?.status ??
    node.properties?.lifecycle_state;
  if (typeof raw !== "string") return null;
  const upper = raw.trim().toUpperCase();
  return PROTECTED_STATE_VALUES.has(upper) ? upper : null;
}

export function PartialMergeModal({
  open,
  onClose,
  scenario,
  nodes,
  flows,
  schemaDrifted,
  defaultTitle,
  defaultTolerance,
  defaultFlowId,
  onCreated,
}: PartialMergeModalProps) {
  const { tx, tEnum } = useI18n();

  const candidateNodes = useMemo(() => {
    const referencedIds = new Set<string>();
    for (const act of scenario.actions ?? []) {
      if (act.target_node_id) referencedIds.add(act.target_node_id);
    }
    for (const imp of scenario.result?.top_impacts ?? []) {
      if (imp.node_id) referencedIds.add(imp.node_id);
    }
    for (const n of nodes) {
      if (n.is_modified || n.is_new) referencedIds.add(n.id);
    }
    const matched = nodes.filter((n) => referencedIds.has(n.id));
    if (matched.length > 0) return matched;
    return nodes.slice(0, 12);
  }, [nodes, scenario]);

  const candidateMetrics = useMemo(() => {
    const set = new Set<string>();
    for (const act of scenario.actions ?? []) {
      if (act.metric_key) set.add(act.metric_key);
    }
    for (const imp of scenario.result?.top_impacts ?? []) {
      if (imp.metric) set.add(imp.metric);
    }
    if (set.size === 0) {
      for (const n of candidateNodes) {
        for (const k of Object.keys(n.metrics ?? {})) {
          set.add(k);
        }
      }
    }
    return Array.from(set);
  }, [candidateNodes, scenario]);

  const [title, setTitle] = useState(defaultTitle);
  const [tolerance, setTolerance] = useState(defaultTolerance);
  const [flowId, setFlowId] = useState(defaultFlowId);
  const [selectedNodeIds, setSelectedNodeIds] = useState<string[]>([]);
  const [selectedMetrics, setSelectedMetrics] = useState<string[]>([]);
  const [allowSchemaDrift, setAllowSchemaDrift] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setTitle(
      defaultTitle || tx(`部分采纳：${scenario.name}`, `Partial Merge: ${scenario.name}`)
    );
    setTolerance(defaultTolerance || "0.05");
    setFlowId(defaultFlowId || "");
    setSelectedNodeIds(
      candidateNodes
        .filter((n) => readLockedState(n) === null)
        .map((n) => n.id)
    );
    setSelectedMetrics(candidateMetrics);
    setAllowSchemaDrift(false);
    setErrorMsg(null);
  }, [
    candidateMetrics,
    candidateNodes,
    defaultFlowId,
    defaultTitle,
    defaultTolerance,
    open,
    scenario.name,
    tx,
  ]);

  const toggleNode = (id: string) => {
    setSelectedNodeIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const toggleMetric = (m: string) => {
    setSelectedMetrics((prev) =>
      prev.includes(m) ? prev.filter((x) => x !== m) : [...prev, m]
    );
  };

  const handleSubmit = async () => {
    if (!title.trim()) {
      setErrorMsg(tx("请填写提案标题", "Proposal title is required"));
      return;
    }
    if (selectedNodeIds.length === 0) {
      setErrorMsg(tx("请至少勾选一个节点", "Select at least one node"));
      return;
    }
    if (schemaDrifted && !allowSchemaDrift) {
      setErrorMsg(
        tx(
          "模型已发生漂移，请先开启漂移回写确认",
          "Enable schema drift override before submitting"
        )
      );
      return;
    }

    setSubmitting(true);
    setErrorMsg(null);
    try {
      const tol = Number.parseFloat(tolerance);
      const created = await axsimApi.createDecision(scenario.id, {
        title: title.trim(),
        tolerance_ratio: Number.isFinite(tol) && tol >= 0 ? tol : 0.05,
        trigger_flow_id: flowId.trim() || null,
        selected_node_ids: selectedNodeIds,
        ...(selectedMetrics.length > 0
          ? { selected_metrics: selectedMetrics }
          : {}),
        ...(schemaDrifted ? { allow_schema_drift: allowSchemaDrift } : {}),
      });
      onCreated(created);
      onClose();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-2xl"
      testId="partial-merge-modal"
      title={
        <>
          <GitMerge className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("选择性合并回写", "Selective Partial Merge")}</span>
        </>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("取消", "Cancel")}
          </Button>
          <Button
            type="button"
            disabled={
              submitting ||
              !title.trim() ||
              selectedNodeIds.length === 0 ||
              (schemaDrifted && !allowSchemaDrift)
            }
            onClick={() => void handleSubmit()}
            data-testid="submit-partial-merge-btn"
          >
            <Send className="h-3.5 w-3.5" />
            {submitting
              ? tx("提交中…", "Submitting…")
              : tx("提交合并提案", "Submit Merge")}
          </Button>
        </>
      }
    >
      <div className="space-y-4 text-xs">
        {/* 3-stage pipeline summary */}
        <div className="grid grid-cols-3 gap-2 rounded-md border border-border bg-muted/25 p-2.5 text-[11px]">
          <div>
            <span className="font-semibold text-xblue">1. </span>
            {tx("勾选节点与指标", "Pick Nodes & Metrics")}
          </div>
          <div>
            <span className="font-semibold text-xblue">2. </span>
            {tx("状态机与漂移校验", "State & Drift Guard")}
          </div>
          <div>
            <span className="font-semibold text-xblue">3. </span>
            {tx("审批并原子写回", "Approve & Writeback")}
          </div>
        </div>

        {errorMsg && (
          <div className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-red-700 dark:text-red-300">
            {errorMsg}
          </div>
        )}

        <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
          <div className="sm:col-span-2 space-y-1">
            <label className="text-muted-foreground">
              {tx("提案标题", "Proposal Title")} *
            </label>
            <Input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              data-testid="partial-merge-title-input"
              className="h-8 text-xs"
            />
          </div>
          <div className="space-y-1">
            <label className="text-muted-foreground">
              {tx("联动流程", "Linked Flow")}
            </label>
            <Select
              value={flowId}
              onChange={(e) => setFlowId(e.target.value)}
              data-testid="partial-merge-flow-select"
              className="h-8 w-full text-xs"
            >
              <option value="">{tx("不联动流程", "None")}</option>
              {flows.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name} ({tEnum(f.status)})
                </option>
              ))}
            </Select>
          </div>
        </div>

        {/* Node selection */}
        <div className="space-y-2 rounded-md border border-border p-3">
          <div className="flex items-center justify-between">
            <span className="font-medium">
              {tx("回写节点范围", "Selected Nodes")} ({selectedNodeIds.length}/
              {candidateNodes.length})
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() =>
                  setSelectedNodeIds(candidateNodes.map((n) => n.id))
                }
                className="text-[11px] text-xblue hover:underline cursor-pointer"
              >
                {tx("全选", "Select All")}
              </button>
              <button
                type="button"
                onClick={() => setSelectedNodeIds([])}
                className="text-[11px] text-muted-foreground hover:underline cursor-pointer"
              >
                {tx("清空", "Clear")}
              </button>
            </div>
          </div>

          <div className="max-h-44 overflow-y-auto space-y-1.5">
            {candidateNodes.map((node) => {
              const checked = selectedNodeIds.includes(node.id);
              const lockedState = readLockedState(node);
              return (
                <label
                  key={node.id}
                  data-testid={`partial-merge-node-row-${node.id}`}
                  className="flex items-center justify-between gap-2 rounded border border-border bg-background px-2.5 py-1.5 cursor-pointer hover:bg-hover-bg"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleNode(node.id)}
                      data-testid={`partial-merge-node-${node.id}`}
                      className="accent-[#2563eb]"
                    />
                    <Badge variant="outline">{node.type_name}</Badge>
                    <span className="font-medium truncate">{node.title}</span>
                    <span className="text-[11px] font-mono-tech text-muted-foreground">
                      ({node.node_key})
                    </span>
                  </div>
                  {lockedState && (
                    <Badge variant="warning" className="shrink-0">
                      <Lock className="h-2.5 w-2.5 mr-1" />
                      {tx("受保护", "Protected")} · {lockedState}
                    </Badge>
                  )}
                </label>
              );
            })}
          </div>
        </div>

        {/* Metric selection */}
        {candidateMetrics.length > 0 && (
          <div className="space-y-2 rounded-md border border-border p-3">
            <div className="font-medium">
              {tx("回写指标过滤", "Selected Metrics")} ({selectedMetrics.length}/
              {candidateMetrics.length})
            </div>
            <div className="flex flex-wrap gap-1.5">
              {candidateMetrics.map((m) => {
                const checked = selectedMetrics.includes(m);
                return (
                  <label
                    key={m}
                    className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 font-mono-tech text-[11px] cursor-pointer ${
                      checked
                        ? "border-xblue bg-xblue-soft text-xblue"
                        : "border-border bg-background text-muted-foreground"
                    }`}
                  >
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleMetric(m)}
                      data-testid={`partial-merge-metric-${m}`}
                      className="accent-[#2563eb]"
                    />
                    {m}
                  </label>
                );
              })}
            </div>
          </div>
        )}

        {/* Schema Drift override switch */}
        {schemaDrifted && (
          <div
            data-testid="partial-merge-drift-confirm-box"
            className="flex items-center justify-between gap-3 rounded-md border border-amber-500/45 bg-amber-500/10 p-3"
          >
            <div className="flex items-start gap-2 text-amber-800 dark:text-amber-300">
              <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
              <div className="space-y-0.5">
                <div className="font-semibold">
                  {tx("允许跨版本漂移回写", "Allow Schema Drift Writeback")}
                </div>
                <div className="text-[11px]">
                  {tx(
                    "当前沙盘基线与生产模型存在差异，确认后仅回写仍兼容的节点与指标。",
                    "Sandbox baseline drifted from published schema; confirm to write back compatible fields."
                  )}
                </div>
              </div>
            </div>
            <Switch
              checked={allowSchemaDrift}
              onCheckedChange={setAllowSchemaDrift}
              data-testid="partial-merge-allow-drift-switch"
            />
          </div>
        )}
      </div>
    </Modal>
  );
}
