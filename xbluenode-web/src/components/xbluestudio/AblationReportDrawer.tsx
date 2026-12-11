import { useState } from "react";
import {
  CheckCircle2,
  FlaskConical,
  Hash,
  Play,
  Plus,
  Trash2,
  XCircle,
} from "lucide-react";
import { useI18n } from "@/i18n";
import {
  xblueApi,
  type AblationCaseSpec,
  type AblationRunRecord,
  type NodeTypeSpec,
} from "@/lib/api/xblue";
import {
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
  Input,
  Select,
  StatusBadge,
} from "@/components/ui/primitives";

export interface AblationReportDrawerProps {
  open: boolean;
  subgraphSlug: string;
  activeDraftId: string | null;
  nodeTypes: NodeTypeSpec[];
  canEdit: boolean;
  onClose: () => void;
}

type AblationMutationKind = AblationCaseSpec["mutation_kind"];

const MUTATION_OPTIONS: readonly {
  value: AblationMutationKind;
  zh: string;
  en: string;
}[] = [
  { value: "DROP_RULE", zh: "剥离规则", en: "Drop Rule" },
  { value: "DISCONNECT_MAPPING", zh: "断开映射", en: "Disconnect Mapping" },
  { value: "CLEAR_NODE_TYPE", zh: "清空节点", en: "Clear Node Type" },
];

export function AblationReportDrawer({
  open,
  subgraphSlug,
  activeDraftId,
  nodeTypes,
  canEdit,
  onClose,
}: AblationReportDrawerProps) {
  const { tx, fmtNum } = useI18n();
  const [cases, setCases] = useState<AblationCaseSpec[]>([]);
  const [result, setResult] = useState<AblationRunRecord | null>(null);
  const [running, setRunning] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const handleAddCase = () => {
    const firstNode = nodeTypes[0];
    const firstMetric =
      firstNode?.properties.find((p) => p.kind === "METRIC")?.name ??
      firstNode?.derived_rules[0]?.target_metric ??
      "risk_score";
    setCases((prev) => [
      ...prev,
      {
        case_name: `ablate_${prev.length + 1}`,
        mutation_kind: "DROP_RULE",
        target_type: firstNode?.name ?? "Warehouse",
        target_member: firstMetric,
        expected_changed_metric: firstMetric,
      },
    ]);
  };

  const updateCase = (idx: number, patch: Partial<AblationCaseSpec>) => {
    setCases((prev) =>
      prev.map((item, i) => (i === idx ? { ...item, ...patch } : item))
    );
  };

  const removeCase = (idx: number) => {
    setCases((prev) => prev.filter((_, i) => i !== idx));
  };

  const handleRunAblation = async () => {
    if (running) return;
    setRunning(true);
    setErrorMsg(null);
    try {
      const cleanedCases = cases
        .map((c) => ({
          ...c,
          case_name: c.case_name.trim(),
          target_type: c.target_type.trim(),
          target_member: c.target_member?.trim() || null,
          expected_changed_metric: c.expected_changed_metric.trim(),
        }))
        .filter(
          (c) =>
            c.case_name.length > 0 &&
            c.target_type.length > 0 &&
            c.expected_changed_metric.length > 0
        );

      const res = await xblueApi.verifySubgraphAblation(subgraphSlug, {
        ...(activeDraftId ? { draft_id: activeDraftId } : {}),
        ...(cleanedCases.length > 0 ? { cases: cleanedCases } : {}),
      });
      setResult(res);
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : tx("体检执行失败", "Ablation failed")
      );
    } finally {
      setRunning(false);
    }
  };

  const hashesMatch =
    result !== null &&
    Boolean(result.repro_hash_run1) &&
    result.repro_hash_run1 === result.repro_hash_run2;

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-2xl"
      testId="ablation-report-drawer"
      closeTestId="close-ablation-drawer-btn"
      title={
        <div className="flex items-center gap-2">
          <FlaskConical className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("副本消融体检", "Ablation QA")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
          {result && (
            <StatusBadge
              status={result.status}
              data-testid="ablation-run-status"
            />
          )}
        </div>
      }
      footer={
        <>
          <Button type="button" variant="outline" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
          <Button
            type="button"
            data-testid="run-ablation-verify-btn"
            disabled={running || !canEdit}
            onClick={() => void handleRunAblation()}
          >
            <Play className="h-3.5 w-3.5" />
            {running ? tx("体检中…", "Running…") : tx("运行体检", "Run Ablation")}
          </Button>
        </>
      }
    >
      {errorMsg && (
        <div
          data-testid="ablation-error-banner"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {/* Optional Custom Ablation Cases */}
      <Card className="p-3 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <span className="font-semibold">
            {tx("消融扰动用例", "Ablation Cases")} ({cases.length})
          </span>
          {canEdit && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              data-testid="add-ablation-case-btn"
              onClick={handleAddCase}
            >
              <Plus className="h-3 w-3" />
              {tx("添加用例", "Add Case")}
            </Button>
          )}
        </div>

        {cases.length === 0 ? (
          <div className="text-[11px] text-muted-foreground">
            {tx(
              "未指定自定义用例时按当前子图规则与映射自动生成默认消融集",
              "Runs automatic rule and mapping ablation suite when empty"
            )}
          </div>
        ) : (
          <div className="space-y-2">
            {cases.map((c, idx) => (
              <div
                key={idx}
                data-testid={`ablation-case-row-${idx}`}
                className="rounded border border-border bg-muted/15 p-2.5 space-y-2"
              >
                <div className="grid grid-cols-12 gap-2 items-center">
                  <div className="col-span-4">
                    <Input
                      value={c.case_name}
                      onChange={(e) =>
                        updateCase(idx, { case_name: e.target.value })
                      }
                      placeholder="drop_risk_rule"
                      className="h-7 font-mono-tech text-xs"
                    />
                  </div>
                  <div className="col-span-4">
                    <Select
                      value={c.mutation_kind}
                      onChange={(e) =>
                        updateCase(idx, {
                          mutation_kind: e.target.value as AblationMutationKind,
                        })
                      }
                      className="h-7 w-full"
                    >
                      {MUTATION_OPTIONS.map((opt) => (
                        <option key={opt.value} value={opt.value}>
                          {tx(opt.zh, opt.en)}
                        </option>
                      ))}
                    </Select>
                  </div>
                  <div className="col-span-3">
                    {nodeTypes.length > 0 ? (
                      <Select
                        value={c.target_type}
                        onChange={(e) =>
                          updateCase(idx, { target_type: e.target.value })
                        }
                        className="h-7 w-full font-mono-tech"
                      >
                        {nodeTypes.map((nt) => (
                          <option key={nt.name} value={nt.name}>
                            {nt.name}
                          </option>
                        ))}
                      </Select>
                    ) : (
                      <Input
                        value={c.target_type}
                        onChange={(e) =>
                          updateCase(idx, { target_type: e.target.value })
                        }
                        placeholder="Warehouse"
                        className="h-7 font-mono-tech text-xs"
                      />
                    )}
                  </div>
                  <div className="col-span-1 flex justify-end">
                    <button
                      type="button"
                      onClick={() => removeCase(idx)}
                      aria-label={tx("删除用例", "Delete case")}
                      className="text-muted-foreground hover:text-red-500 cursor-pointer"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2">
                  <Input
                    value={c.target_member ?? ""}
                    onChange={(e) =>
                      updateCase(idx, { target_member: e.target.value })
                    }
                    placeholder={tx("目标成员 / 规则字段", "Target member")}
                    className="h-7 font-mono-tech text-xs"
                  />
                  <Input
                    value={c.expected_changed_metric}
                    onChange={(e) =>
                      updateCase(idx, {
                        expected_changed_metric: e.target.value,
                      })
                    }
                    placeholder={tx("预期变动指标", "Expected changed metric")}
                    className="h-7 font-mono-tech text-xs"
                  />
                </div>
              </div>
            ))}
          </div>
        )}
      </Card>

      {!result ? (
        <EmptyState
          title={tx("尚未运行消融体检", "No ablation report yet")}
          className="py-10"
        />
      ) : (
        <div className="space-y-4" data-testid="ablation-report-body">
          {/* Reproducibility Dual-Run Hash Strip */}
          <Card className="p-3 space-y-2" data-testid="ablation-repro-card">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 font-semibold">
                <Hash className="h-3.5 w-3.5 text-xblue" />
                <span>{tx("双跑确定性哈希", "Dual-Run Reproducibility")}</span>
              </div>
              <Badge
                variant={hashesMatch ? "success" : "danger"}
                data-testid="ablation-repro-badge"
              >
                {hashesMatch
                  ? tx("双跑一致", "Deterministic Match")
                  : tx("双跑不一致", "Hash Mismatch")}
              </Badge>
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 font-mono-tech text-[11px]">
              <div className="rounded border border-border bg-muted/30 px-2.5 py-1.5 truncate">
                <span className="text-muted-foreground mr-1.5">#1:</span>
                <span data-testid="ablation-hash-run1">
                  {result.repro_hash_run1 || "-"}
                </span>
              </div>
              <div className="rounded border border-border bg-muted/30 px-2.5 py-1.5 truncate">
                <span className="text-muted-foreground mr-1.5">#2:</span>
                <span data-testid="ablation-hash-run2">
                  {result.repro_hash_run2 || "-"}
                </span>
              </div>
            </div>
          </Card>

          {/* 4-Grid Holdout Scorecard */}
          <div
            className="grid grid-cols-2 sm:grid-cols-4 gap-2.5"
            data-testid="ablation-4grid-scorecard"
          >
            <Card
              className="p-3 space-y-1 border-emerald-500/30 bg-emerald-500/5"
              data-testid="ablation-cell-tp"
            >
              <div className="text-[11px] text-muted-foreground">
                {tx("报对 (TP)", "True Pos (TP)")}
              </div>
              <div className="text-lg font-semibold font-mono-tech tabular-nums text-emerald-700 dark:text-emerald-300">
                {fmtNum(result.true_positives, 0)}
              </div>
            </Card>

            <Card
              className="p-3 space-y-1 border-red-500/30 bg-red-500/5"
              data-testid="ablation-cell-fp"
            >
              <div className="text-[11px] text-muted-foreground">
                {tx("误报 (FP)", "False Pos (FP)")}
              </div>
              <div className="text-lg font-semibold font-mono-tech tabular-nums text-red-600 dark:text-red-400">
                {fmtNum(result.false_positives, 0)}
              </div>
            </Card>

            <Card
              className="p-3 space-y-1 border-amber-500/30 bg-amber-500/5"
              data-testid="ablation-cell-fn"
            >
              <div className="text-[11px] text-muted-foreground">
                {tx("漏报 (FN)", "False Neg (FN)")}
              </div>
              <div className="text-lg font-semibold font-mono-tech tabular-nums text-amber-700 dark:text-amber-300">
                {fmtNum(result.false_negatives, 0)}
              </div>
            </Card>

            <Card
              className="p-3 space-y-1"
              data-testid="ablation-cell-abstain"
            >
              <div className="text-[11px] text-muted-foreground">
                {tx("弃权", "Abstained")}
              </div>
              <div className="text-lg font-semibold font-mono-tech tabular-nums">
                {fmtNum(result.abstentions, 0)}
              </div>
            </Card>
          </div>

          {/* Per-Case Ablation Diff Table */}
          <Card className="overflow-hidden">
            <div className="border-b border-border bg-muted/30 px-3 py-2 font-semibold">
              {tx("逐项消融差异", "Per-Case Ablation Diff")} (
              {result.diff_report.length})
            </div>
            {result.diff_report.length === 0 ? (
              <div className="px-3 py-6 text-center text-muted-foreground">
                {tx("暂无差异条目", "No case diff rows")}
              </div>
            ) : (
              <div className="overflow-x-auto">
                <table
                  className="w-full text-xs border-collapse"
                  data-testid="ablation-diff-table"
                >
                  <thead>
                    <tr className="border-b border-border bg-muted/15 text-left text-muted-foreground">
                      <th className="px-3 py-2 font-medium">
                        {tx("用例", "Case")}
                      </th>
                      <th className="px-3 py-2 font-medium text-right">
                        {tx("变动节点", "Changed Nodes")}
                      </th>
                      <th className="px-3 py-2 font-medium text-right">
                        {tx("最大绝对差", "Max Abs Diff")}
                      </th>
                      <th className="px-3 py-2 font-medium text-right">
                        {tx("不变量", "Invariant")}
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border">
                    {result.diff_report.map((row, idx) => (
                      <tr
                        key={`${row.case_name}-${idx}`}
                        data-testid={`ablation-diff-row-${idx}`}
                      >
                        <td className="px-3 py-2 font-mono-tech font-medium">
                          {row.case_name}
                        </td>
                        <td className="px-3 py-2 text-right font-mono-tech tabular-nums">
                          {fmtNum(row.changed_nodes, 0)}
                        </td>
                        <td className="px-3 py-2 text-right font-mono-tech tabular-nums">
                          {fmtNum(row.max_abs_diff, 4)}
                        </td>
                        <td className="px-3 py-2 text-right">
                          {row.invariant_satisfied ? (
                            <Badge variant="success" className="gap-1">
                              <CheckCircle2 className="h-3 w-3" />
                              {tx("成立", "Pass")}
                            </Badge>
                          ) : (
                            <Badge variant="danger" className="gap-1">
                              <XCircle className="h-3 w-3" />
                              {tx("违背", "Violated")}
                            </Badge>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Card>
        </div>
      )}
    </Drawer>
  );
}
