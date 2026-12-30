import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Check,
  GitMerge,
  Link2,
  Play,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { isEnterSubmit } from "@/lib/keyboard";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import { axhubApi, type Dataset } from "@/lib/api/axhub";
import type { ErDecision, ErMode } from "@/lib/api/enums";
import {
  xblueApi,
  type ErCandidateRecord,
  type ErComparisonKind,
  type ErComparisonRule,
  type ErRunRecord,
  type ErRunRequest,
  type NodeTypeSpec,
} from "@/lib/api/xblue";
import {
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
  Input,
  NumberInput,
  SegmentedControl,
  Select,
} from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface EntityResolutionDrawerProps {
  open: boolean;
  subgraphSlug: string;
  nodeTypes: readonly NodeTypeSpec[];
  datasets?: readonly Dataset[];
  canEdit: boolean;
  onClose: () => void;
}

interface ComparisonRuleRow {
  id: string;
  column: string;
  kind: ErComparisonKind;
  thresholdsText: string;
}

interface ParsedBayesField {
  column: string;
  kind?: string;
  matchWeight: number;
  tfAdjustment: number;
  bayesFactor?: number;
  leftPreview?: string;
  rightPreview?: string;
}

interface ParsedBayesBreakdown {
  priorProbability: number | null;
  autoMerge: boolean;
  fields: ParsedBayesField[];
}

const COMPARISON_KINDS: readonly ErComparisonKind[] = [
  "EXACT",
  "JARO_WINKLER",
  "LEVENSHTEIN",
  "NUMERIC_TOLERANCE",
];

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function readFiniteNumber(val: unknown): number | null {
  if (typeof val === "number" && Number.isFinite(val)) return val;
  if (typeof val === "string" && val.trim().length > 0) {
    const parsed = Number(val);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function readPreviewText(val: unknown): string | undefined {
  if (val === null || val === undefined) return undefined;
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return undefined;
}

function parseBayesBreakdown(raw: unknown): ParsedBayesBreakdown {
  if (!isRecord(raw)) {
    return { priorProbability: null, autoMerge: false, fields: [] };
  }
  const priorProbability = readFiniteNumber(raw.prior_probability);
  const autoMerge = raw.auto_merge === true;
  const fields: ParsedBayesField[] = [];

  if (Array.isArray(raw.fields)) {
    for (const item of raw.fields) {
      if (!isRecord(item)) continue;
      const column =
        typeof item.column === "string" && item.column.trim().length > 0
          ? item.column.trim()
          : null;
      if (!column) continue;
      const mw =
        readFiniteNumber(item.match_weight) ??
        readFiniteNumber(item.weight) ??
        0;
      const tfAdj = readFiniteNumber(item.tf_adjustment) ?? 0;
      const bf = readFiniteNumber(item.bayes_factor) ?? undefined;
      fields.push({
        column,
        kind: typeof item.kind === "string" ? item.kind : undefined,
        matchWeight: mw,
        tfAdjustment: tfAdj,
        bayesFactor: bf,
        leftPreview: readPreviewText(item.left_preview),
        rightPreview: readPreviewText(item.right_preview),
      });
    }
    return { priorProbability, autoMerge, fields };
  }

  for (const [key, val] of Object.entries(raw)) {
    if (key === "prior_probability" || key === "auto_merge") continue;
    const numeric = readFiniteNumber(val);
    if (numeric !== null) {
      fields.push({
        column: key,
        matchWeight: numeric,
        tfAdjustment: 0,
      });
    } else if (isRecord(val)) {
      const mw =
        readFiniteNumber(val.match_weight) ??
        readFiniteNumber(val.weight) ??
        readFiniteNumber(val.score);
      if (mw !== null) {
        fields.push({
          column: key,
          kind: typeof val.kind === "string" ? val.kind : undefined,
          matchWeight: mw,
          tfAdjustment: readFiniteNumber(val.tf_adjustment) ?? 0,
          bayesFactor: readFiniteNumber(val.bayes_factor) ?? undefined,
          leftPreview: readPreviewText(val.left_preview),
          rightPreview: readPreviewText(val.right_preview),
        });
      }
    }
  }

  return { priorProbability, autoMerge, fields };
}

function parseThresholdsList(text: string): number[] | undefined {
  const parts = text
    .split(/[,，\s]+/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0)
    .map((s) => Number(s))
    .filter((n) => Number.isFinite(n));
  return parts.length > 0 ? parts : undefined;
}

function decisionBadgeVariant(
  decision: ErDecision
): "success" | "xblue" | "danger" | "warning" {
  if (decision === "MERGED") return "success";
  if (decision === "BRIDGED") return "xblue";
  if (decision === "REJECTED") return "danger";
  return "warning";
}

export function EntityResolutionDrawer({
  open,
  subgraphSlug,
  nodeTypes,
  datasets: propDatasets = [],
  canEdit,
  onClose,
}: EntityResolutionDrawerProps) {
  const { locale, tx, fmtNum } = useI18n();

  const [fetchedDatasets, setFetchedDatasets] = useState<Dataset[]>([]);
  const [datasetsLoading, setDatasetsLoading] = useState(false);

  const [targetTypeName, setTargetTypeName] = useState<string>("");
  const [mode, setMode] = useState<ErMode>("DEDUPE");
  const [selectedDatasets, setSelectedDatasets] = useState<string[]>([]);
  const [customDatasetInput, setCustomDatasetInput] = useState<string>("");
  const [blockingRules, setBlockingRules] = useState<string[]>([
    "l.name = r.name",
  ]);
  const [newBlockingRule, setNewBlockingRule] = useState<string>("");
  const [comparisons, setComparisons] = useState<ComparisonRuleRow[]>([
    {
      id: "cmp-1",
      column: "name",
      kind: "JARO_WINKLER",
      thresholdsText: "0.92, 0.80",
    },
    {
      id: "cmp-2",
      column: "tax_id",
      kind: "EXACT",
      thresholdsText: "",
    },
  ]);
  const [reviewThreshold, setReviewThreshold] = useState<number>(0.6);
  const [autoMergeThreshold, setAutoMergeThreshold] = useState<number>(0.92);

  const [running, setRunning] = useState(false);
  const [deciding, setDeciding] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [activeRun, setActiveRun] = useState<ErRunRecord | null>(null);
  const [candidates, setCandidates] = useState<ErCandidateRecord[]>([]);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());

  const mergedDatasets = useMemo(() => {
    const byName = new Map<string, Dataset>();
    for (const ds of propDatasets) {
      byName.set(ds.name, ds);
    }
    for (const ds of fetchedDatasets) {
      byName.set(ds.name, ds);
    }
    return Array.from(byName.values());
  }, [fetchedDatasets, propDatasets]);

  const loadDatasets = useCallback(async () => {
    setDatasetsLoading(true);
    try {
      const res = await axhubApi.listDatasets({ limit: 100 });
      const items = Array.isArray(res?.items) ? res.items : [];
      setFetchedDatasets(items);
    } catch {
      // Keep fallback datasets passed from parent
    } finally {
      setDatasetsLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    void loadDatasets();
  }, [open, loadDatasets]);

  useEffect(() => {
    if (!targetTypeName && nodeTypes.length > 0) {
      setTargetTypeName(nodeTypes[0]?.name ?? "");
    }
  }, [nodeTypes, targetTypeName]);

  useEffect(() => {
    if (selectedDatasets.length === 0 && mergedDatasets.length > 0) {
      const first = mergedDatasets[0]?.name;
      if (first) {
        setSelectedDatasets([first]);
      }
    }
  }, [mergedDatasets, selectedDatasets.length]);

  const sortedCandidates = useMemo(
    () =>
      [...candidates].sort(
        (a, b) => b.match_probability - a.match_probability
      ),
    [candidates]
  );

  const toggleDataset = (name: string) => {
    setSelectedDatasets((prev) =>
      prev.includes(name) ? prev.filter((item) => item !== name) : [...prev, name]
    );
  };

  const handleAddCustomDataset = () => {
    const trimmed = customDatasetInput.trim();
    if (!trimmed) return;
    setSelectedDatasets((prev) =>
      prev.includes(trimmed) ? prev : [...prev, trimmed]
    );
    setCustomDatasetInput("");
  };

  const handleAddBlockingRule = () => {
    const trimmed = newBlockingRule.trim();
    if (!trimmed) return;
    setBlockingRules((prev) => [...prev, trimmed]);
    setNewBlockingRule("");
  };

  const handleAddComparison = () => {
    setComparisons((prev) => [
      ...prev,
      {
        id: `cmp-${Date.now()}-${prev.length}`,
        column: "",
        kind: "JARO_WINKLER",
        thresholdsText: "0.9, 0.75",
      },
    ]);
  };

  const handleRunEr = async () => {
    const cleanTarget = targetTypeName.trim();
    if (!cleanTarget) {
      setErrorMsg(tx("请指定目标对象类型", "Target type is required"));
      return;
    }
    const cleanComparisons: ErComparisonRule[] = comparisons
      .filter((row) => row.column.trim().length > 0)
      .map((row) => {
        const thresholds = parseThresholdsList(row.thresholdsText);
        return {
          column: row.column.trim(),
          kind: row.kind,
          ...(thresholds ? { thresholds } : {}),
        };
      });

    const req: ErRunRequest = {
      target_type_name: cleanTarget,
      mode,
      source_datasets: selectedDatasets,
      blocking_rules: blockingRules
        .map((r) => r.trim())
        .filter((r) => r.length > 0),
      comparisons: cleanComparisons,
      review_threshold: reviewThreshold,
      auto_merge_threshold: autoMergeThreshold,
      max_candidates: 200,
    };

    setRunning(true);
    setErrorMsg(null);
    setSelectedIds(new Set());
    try {
      const run = await xblueApi.runEr(req, subgraphSlug);
      setActiveRun(run);
      const candResp = await xblueApi.listErCandidates(run.id, 200);
      const items = Array.isArray(candResp?.items) ? candResp.items : [];
      setCandidates(items);
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : tx("对齐任务失败", "ER run failed")
      );
    } finally {
      setRunning(false);
    }
  };

  const applyDecisionToIds = async (
    ids: readonly string[],
    decision: ErDecision
  ) => {
    if (!canEdit || ids.length === 0 || deciding) return;
    setDeciding(true);
    setErrorMsg(null);
    try {
      const updatedMap = new Map<string, ErCandidateRecord>();
      for (const id of ids) {
        const updated = await xblueApi.decideErCandidate(id, { decision });
        updatedMap.set(id, updated);
      }
      setCandidates((prev) =>
        prev.map((item) => updatedMap.get(item.id) ?? item)
      );
      setSelectedIds((prev) => {
        const next = new Set(prev);
        for (const id of ids) {
          next.delete(id);
        }
        return next;
      });
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("裁决提交失败", "Decision update failed")
      );
    } finally {
      setDeciding(false);
    }
  };

  const allSelected =
    sortedCandidates.length > 0 &&
    sortedCandidates.every((c) => selectedIds.has(c.id));

  const toggleSelectAll = () => {
    if (allSelected) {
      setSelectedIds(new Set());
    } else {
      setSelectedIds(new Set(sortedCandidates.map((c) => c.id)));
    }
  };

  const toggleSelectCandidate = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const pairsEvaluated = useMemo(() => {
    if (!activeRun || !isRecord(activeRun.summary_json)) return null;
    return readFiniteNumber(activeRun.summary_json.pairs_evaluated);
  }, [activeRun]);

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-3xl"
      testId="studio-er-drawer"
      closeTestId="studio-er-close-btn"
      title={
        <div className="flex items-center gap-2">
          <GitMerge className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("概率实体对齐", "Entity Resolution")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
        </div>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          <Button
            type="button"
            variant="primary"
            disabled={!canEdit || running || !targetTypeName.trim()}
            onClick={() => void handleRunEr()}
            data-testid="studio-er-run"
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("计算中…", "Running…") : tx("运行对齐", "Run Match")}
          </Button>
        </>
      }
    >
      {errorMsg && (
        <div
          data-testid="studio-er-error"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {/* Configuration Section */}
      <Card className="p-3 space-y-3">
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("目标类型", "Target Type")}
            </label>
            {nodeTypes.length > 0 ? (
              <Select
                value={targetTypeName}
                onChange={(e) => setTargetTypeName(e.target.value)}
                className="w-full font-mono-tech"
                data-testid="studio-er-target-type"
              >
                {nodeTypes.map((nt) => (
                  <option key={nt.name} value={nt.name}>
                    {nt.display_name ? `${nt.display_name} (${nt.name})` : nt.name}
                  </option>
                ))}
              </Select>
            ) : (
              <Input
                value={targetTypeName}
                onChange={(e) => setTargetTypeName(e.target.value)}
                placeholder="Supplier"
                data-testid="studio-er-target-type"
              />
            )}
          </div>

          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("对齐模式", "Match Mode")}
            </label>
            <SegmentedControl<ErMode>
              value={mode}
              onChange={setMode}
              className="w-full grid grid-cols-2"
              items={[
                {
                  key: "DEDUPE",
                  label: translateV7StudioGraphEnum("DEDUPE", locale),
                  testId: "studio-er-mode-dedupe",
                },
                {
                  key: "LINK",
                  label: translateV7StudioGraphEnum("LINK", locale),
                  testId: "studio-er-mode-link",
                },
              ]}
            />
          </div>
        </div>

        {/* Source Datasets */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-muted-foreground font-medium">
              {tx("源数据集", "Source Datasets")} ({selectedDatasets.length})
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={datasetsLoading}
              onClick={() => void loadDatasets()}
            >
              <RefreshCw
                className={cn("h-3 w-3", datasetsLoading && "animate-spin")}
              />
              {tx("刷新", "Refresh")}
            </Button>
          </div>
          {mergedDatasets.length > 0 && (
            <div className="flex flex-wrap gap-1.5 max-h-24 overflow-y-auto p-1.5 rounded-md border border-border bg-muted/20">
              {mergedDatasets.map((ds) => {
                const checked = selectedDatasets.includes(ds.name);
                return (
                  <button
                    key={ds.id}
                    type="button"
                    onClick={() => toggleDataset(ds.name)}
                    className={cn(
                      "inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] font-mono-tech transition-colors cursor-pointer",
                      checked
                        ? "border-xblue bg-xblue-soft text-xblue font-medium"
                        : "border-border bg-card text-foreground/85 hover:border-xblue/50"
                    )}
                  >
                    {checked && <Check className="h-3 w-3 shrink-0" />}
                    <span>{ds.name}</span>
                  </button>
                );
              })}
            </div>
          )}
          <div className="flex items-center gap-1.5">
            <Input
              value={customDatasetInput}
              onChange={(e) => setCustomDatasetInput(e.target.value)}
              onKeyDown={(e) => {
                if (isEnterSubmit(e, { allowShift: true })) {
                  e.preventDefault();
                  handleAddCustomDataset();
                }
              }}
              placeholder="erp_suppliers"
              className="font-mono-tech"
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleAddCustomDataset}
            >
              <Plus className="h-3.5 w-3.5" />
              {tx("添加", "Add")}
            </Button>
          </div>
        </div>

        {/* Blocking Rules */}
        <div className="space-y-1.5">
          <label className="block text-muted-foreground font-medium">
            {tx("阻塞键规则", "Blocking Rules")}
          </label>
          <div className="flex flex-wrap gap-1.5">
            {blockingRules.map((rule, idx) => (
              <span
                key={`${rule}-${idx}`}
                className="inline-flex items-center gap-1 rounded-md border border-border bg-muted/40 px-2 py-0.5 font-mono-tech text-[11px]"
              >
                <span>{rule}</span>
                <button
                  type="button"
                  onClick={() =>
                    setBlockingRules((prev) => prev.filter((_, i) => i !== idx))
                  }
                  className="text-muted-foreground hover:text-foreground cursor-pointer"
                  aria-label={tx("移除规则", "Remove rule")}
                >
                  <X className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
          <div className="flex items-center gap-1.5">
            <Input
              value={newBlockingRule}
              onChange={(e) => setNewBlockingRule(e.target.value)}
              onKeyDown={(e) => {
                if (isEnterSubmit(e, { allowShift: true })) {
                  e.preventDefault();
                  handleAddBlockingRule();
                }
              }}
              placeholder="l.city = r.city"
              className="font-mono-tech"
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleAddBlockingRule}
            >
              <Plus className="h-3.5 w-3.5" />
              {tx("添加", "Add")}
            </Button>
          </div>
        </div>

        {/* Field Comparisons */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground font-medium">
              {tx("字段匹配规则", "Field Comparisons")}
            </span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleAddComparison}
            >
              <Plus className="h-3 w-3" />
              {tx("新增字段", "Add Field")}
            </Button>
          </div>
          <div className="space-y-1.5">
            {comparisons.map((row) => (
              <div
                key={row.id}
                className="grid grid-cols-12 gap-1.5 items-center"
              >
                <div className="col-span-4">
                  <Input
                    value={row.column}
                    onChange={(e) =>
                      setComparisons((prev) =>
                        prev.map((item) =>
                          item.id === row.id
                            ? { ...item, column: e.target.value }
                            : item
                        )
                      )
                    }
                    placeholder="company_name"
                    className="font-mono-tech"
                  />
                </div>
                <div className="col-span-4">
                  <Select
                    value={row.kind}
                    onChange={(e) =>
                      setComparisons((prev) =>
                        prev.map((item) =>
                          item.id === row.id
                            ? {
                                ...item,
                                kind: e.target.value as ErComparisonKind,
                              }
                            : item
                        )
                      )
                    }
                    className="w-full"
                  >
                    {COMPARISON_KINDS.map((kind) => (
                      <option key={kind} value={kind}>
                        {translateV7StudioGraphEnum(kind, locale)}
                      </option>
                    ))}
                  </Select>
                </div>
                <div className="col-span-3">
                  <Input
                    value={row.thresholdsText}
                    onChange={(e) =>
                      setComparisons((prev) =>
                        prev.map((item) =>
                          item.id === row.id
                            ? { ...item, thresholdsText: e.target.value }
                            : item
                        )
                      )
                    }
                    placeholder="0.92, 0.80"
                    className="font-mono-tech"
                  />
                </div>
                <div className="col-span-1 flex justify-end">
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={comparisons.length <= 1}
                    onClick={() =>
                      setComparisons((prev) =>
                        prev.filter((item) => item.id !== row.id)
                      )
                    }
                    aria-label={tx("删除字段", "Delete field")}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </div>
              </div>
            ))}
          </div>
        </div>

        {/* Thresholds */}
        <div className="grid grid-cols-2 gap-3 pt-1">
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("审核阈值", "Review Threshold")}
            </label>
            <NumberInput
              value={reviewThreshold}
              onChange={setReviewThreshold}
              min={0}
              max={1}
              step={0.05}
              aria-label={tx("审核阈值", "Review Threshold")}
            />
          </div>
          <div className="space-y-1">
            <label className="block text-muted-foreground font-medium">
              {tx("自动合并阈值", "Auto-Merge Threshold")}
            </label>
            <NumberInput
              value={autoMergeThreshold}
              onChange={setAutoMergeThreshold}
              min={0}
              max={1}
              step={0.02}
              aria-label={tx("自动合并阈值", "Auto-Merge Threshold")}
            />
          </div>
        </div>
      </Card>

      {/* Candidates Review Section */}
      <div className="space-y-2.5" data-testid="studio-er-candidate-list">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold">
              {tx("候选匹配对", "Candidate Pairs")}
            </span>
            <Badge variant="neutral" className="font-mono-tech">
              {fmtNum(sortedCandidates.length, 0)}
            </Badge>
            {pairsEvaluated !== null && (
              <Badge variant="outline" className="font-mono-tech">
                {tx("评估对数", "Evaluated")}: {fmtNum(pairsEvaluated, 0)}
              </Badge>
            )}
            {activeRun && (
              <Badge variant="xblue" className="font-mono-tech">
                #{activeRun.id.slice(0, 8)}
              </Badge>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {sortedCandidates.length > 0 && (
              <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground cursor-pointer mr-1">
                <input
                  type="checkbox"
                  checked={allSelected}
                  onChange={toggleSelectAll}
                />
                <span>
                  {tx("全选", "Select All")} ({selectedIds.size})
                </span>
              </label>
            )}
            <Button
              type="button"
              variant="primary"
              size="sm"
              disabled={!canEdit || deciding || selectedIds.size === 0}
              onClick={() =>
                void applyDecisionToIds(Array.from(selectedIds), "MERGED")
              }
              data-testid="studio-er-batch-merge"
            >
              <GitMerge className="h-3 w-3" />
              {tx("批量合并", "Merge")}
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!canEdit || deciding || selectedIds.size === 0}
              onClick={() =>
                void applyDecisionToIds(Array.from(selectedIds), "BRIDGED")
              }
              data-testid="studio-er-batch-bridge"
            >
              <Link2 className="h-3 w-3" />
              {tx("批量桥接", "Bridge")}
            </Button>
            <Button
              type="button"
              variant="danger"
              size="sm"
              disabled={!canEdit || deciding || selectedIds.size === 0}
              onClick={() =>
                void applyDecisionToIds(Array.from(selectedIds), "REJECTED")
              }
              data-testid="studio-er-batch-reject"
            >
              <X className="h-3 w-3" />
              {tx("批量忽略", "Reject")}
            </Button>
          </div>
        </div>

        {sortedCandidates.length === 0 ? (
          <EmptyState
            title={
              activeRun
                ? tx("当前阈值下无候选匹配对", "No candidate pairs above threshold")
                : tx("配置规则并运行对齐以生成候选对", "Configure rules and run match to inspect candidates")
            }
          />
        ) : (
          <div className="space-y-2">
            {sortedCandidates.map((cand, idx) => {
              const breakdown = parseBayesBreakdown(cand.bayes_breakdown);
              const maxAbsWeight = Math.max(
                1,
                ...breakdown.fields.map((f) =>
                  Math.abs(f.matchWeight + f.tfAdjustment)
                )
              );
              const checked = selectedIds.has(cand.id);

              return (
                <Card
                  key={cand.id}
                  data-testid={`studio-er-candidate-${idx}`}
                  className={cn(
                    "p-3 space-y-2 transition-colors",
                    checked && "border-xblue bg-xblue-soft/15"
                  )}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <input
                        type="checkbox"
                        checked={checked}
                        onChange={() => toggleSelectCandidate(cand.id)}
                        aria-label={tx("勾选候选对", "Select candidate")}
                      />
                      <div className="flex flex-wrap items-center gap-1.5 font-mono-tech text-xs min-w-0">
                        <span className="rounded bg-muted px-1.5 py-0.5 font-medium truncate max-w-[190px]">
                          {cand.left_source}:{cand.left_key}
                        </span>
                        <span className="text-muted-foreground">↔</span>
                        <span className="rounded bg-muted px-1.5 py-0.5 font-medium truncate max-w-[190px]">
                          {cand.right_source}:{cand.right_key}
                        </span>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <Badge variant="xblue" className="font-mono-tech">
                        {(cand.match_probability * 100).toFixed(1)}%
                      </Badge>
                      <Badge variant="outline" className="font-mono-tech">
                        {tx("权重", "Weight")} {cand.match_weight >= 0 ? "+" : ""}
                        {cand.match_weight.toFixed(2)}
                      </Badge>
                      <Badge variant="neutral" className="font-mono-tech">
                        {cand.cluster_id}
                      </Badge>
                      <Badge variant={decisionBadgeVariant(cand.decision)}>
                        {translateV7StudioGraphEnum(cand.decision, locale)}
                      </Badge>
                    </div>
                  </div>

                  {/* Per-field Bayes weight contribution bars */}
                  {breakdown.fields.length > 0 && (
                    <div className="space-y-1.5 rounded-md border border-border/70 bg-muted/20 p-2">
                      <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                        <span>{tx("逐字段匹配加减分", "Field Weight Contributions")}</span>
                        {breakdown.priorProbability !== null && (
                          <span className="font-mono-tech">
                            {tx("先验", "Prior")}:{" "}
                            {(breakdown.priorProbability * 100).toFixed(1)}%
                          </span>
                        )}
                      </div>
                      {breakdown.fields.map((field) => {
                        const netWeight = field.matchWeight + field.tfAdjustment;
                        const pct = Math.min(
                          100,
                          Math.round((Math.abs(netWeight) / maxAbsWeight) * 100)
                        );
                        const isPos = netWeight >= 0;
                        return (
                          <div
                            key={`${cand.id}-${field.column}`}
                            className="grid grid-cols-12 items-center gap-2 text-[11px]"
                          >
                            <div className="col-span-4 truncate">
                              <span className="font-mono-tech font-medium">
                                {field.column}
                              </span>
                              {(field.leftPreview || field.rightPreview) && (
                                <span className="ml-1.5 text-[10px] text-muted-foreground truncate">
                                  ({field.leftPreview ?? "-"} /{" "}
                                  {field.rightPreview ?? "-"})
                                </span>
                              )}
                            </div>
                            <div className="col-span-6 grid grid-cols-2 items-center gap-0.5 h-3">
                              <div className="flex justify-end h-2 bg-muted/60 rounded-l overflow-hidden">
                                {!isPos && (
                                  <div
                                    className="h-full bg-rose-500/80 rounded-l"
                                    style={{ width: `${pct}%` }}
                                  />
                                )}
                              </div>
                              <div className="flex justify-start h-2 bg-muted/60 rounded-r overflow-hidden">
                                {isPos && (
                                  <div
                                    className="h-full bg-xblue rounded-r"
                                    style={{ width: `${pct}%` }}
                                  />
                                )}
                              </div>
                            </div>
                            <div
                              className={cn(
                                "col-span-2 text-right font-mono-tech tabular-nums",
                                isPos
                                  ? "text-xblue"
                                  : "text-rose-600 dark:text-rose-400"
                              )}
                            >
                              {netWeight >= 0 ? "+" : ""}
                              {netWeight.toFixed(2)}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {/* Per-item action buttons */}
                  <div className="flex items-center justify-end gap-1.5 pt-0.5">
                    <Button
                      type="button"
                      size="sm"
                      variant={cand.decision === "MERGED" ? "primary" : "outline"}
                      disabled={!canEdit || deciding}
                      onClick={() => void applyDecisionToIds([cand.id], "MERGED")}
                    >
                      {tx("合并", "Merge")}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant={cand.decision === "BRIDGED" ? "primary" : "outline"}
                      disabled={!canEdit || deciding}
                      onClick={() => void applyDecisionToIds([cand.id], "BRIDGED")}
                    >
                      {tx("桥接", "Bridge")}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant={cand.decision === "REJECTED" ? "danger" : "ghost"}
                      disabled={!canEdit || deciding}
                      onClick={() =>
                        void applyDecisionToIds([cand.id], "REJECTED")
                      }
                    >
                      {tx("忽略", "Reject")}
                    </Button>
                  </div>
                </Card>
              );
            })}
          </div>
        )}
      </div>
    </Drawer>
  );
}
