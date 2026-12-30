import { useCallback, useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  Crosshair,
  History,
  Loader2,
  RotateCcw,
  Send,
  Sparkles,
  X,
} from "lucide-react";
import {
  listDashboardSnapshots,
  restoreDashboardSnapshot,
  runDashboardCopilot,
  type DashboardDetail,
  type DashboardPatchOp,
  type DashboardRecord,
  type DashboardSnapshotRecord,
  type ViewCopilotResponse,
} from "@/lib/api/xblueview";
import {
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
  Select,
  Textarea,
} from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { getWidgetKindLabel } from "./utils";

export interface ViewCopilotDrawerProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly dashboard: DashboardDetail;
  readonly focusedWidgetId: string | null;
  readonly onChangeFocusedWidgetId: (widgetId: string | null) => void;
  readonly onPatched: (resp: ViewCopilotResponse) => void;
  readonly onRestored: (restored: DashboardRecord) => Promise<void> | void;
}

export function ViewCopilotDrawer({
  open,
  onClose,
  dashboard,
  focusedWidgetId,
  onChangeFocusedWidgetId,
  onPatched,
  onRestored,
}: ViewCopilotDrawerProps) {
  const { isZh, tx, fmtTime } = useI18n();

  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [lastResult, setLastResult] = useState<ViewCopilotResponse | null>(
    null
  );
  const [snapshots, setSnapshots] = useState<DashboardSnapshotRecord[]>([]);
  const [loadingSnapshots, setLoadingSnapshots] = useState(false);
  const [restoringId, setRestoringId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [noticeMsg, setNoticeMsg] = useState<string | null>(null);

  const focusedWidget = useMemo(
    () => dashboard.widgets.find((w) => w.id === focusedWidgetId) ?? null,
    [dashboard.widgets, focusedWidgetId]
  );

  const loadSnapshots = useCallback(async () => {
    if (!dashboard.id) return;
    setLoadingSnapshots(true);
    try {
      const res = await listDashboardSnapshots(dashboard.id);
      setSnapshots(Array.isArray(res?.items) ? res.items : []);
    } catch {
      setSnapshots([]);
    } finally {
      setLoadingSnapshots(false);
    }
  }, [dashboard.id]);

  useEffect(() => {
    if (open) {
      void loadSnapshots();
    }
  }, [open, loadSnapshots]);

  const formatOpBadge = (op: DashboardPatchOp["op"]) => {
    switch (op) {
      case "ADD_WIDGET":
        return {
          variant: "success" as const,
          label: tx("新增组件", "Add Widget"),
        };
      case "UPDATE_WIDGET":
        return {
          variant: "xblue" as const,
          label: tx("更新组件", "Update Widget"),
        };
      case "REMOVE_WIDGET":
        return {
          variant: "danger" as const,
          label: tx("移除组件", "Remove Widget"),
        };
      case "REFLOW_LAYOUT":
        return {
          variant: "neutral" as const,
          label: tx("重排布局", "Reflow Layout"),
        };
    }
  };

  const handleSubmitPatch = async () => {
    const trimmed = prompt.trim();
    if (!trimmed || submitting) return;
    setSubmitting(true);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const resp = await runDashboardCopilot(dashboard.id, {
        prompt: trimmed,
        ...(focusedWidget ? { focused_widget_id: focusedWidget.id } : {}),
      });
      setLastResult(resp);
      setPrompt("");
      onPatched(resp);
      await loadSnapshots();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleRestoreSnapshot = async (snapshotId: string) => {
    if (restoringId !== null) return;
    setRestoringId(snapshotId);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const restored = await restoreDashboardSnapshot(dashboard.id, snapshotId);
      await onRestored(restored);
      await loadSnapshots();
      setNoticeMsg(
        tx(
          `已回退至快照 #${snapshotId.slice(0, 8)}`,
          `Restored snapshot #${snapshotId.slice(0, 8)}`
        )
      );
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setRestoringId(null);
    }
  };

  const quickPrompts = [
    tx("新增近 7 日履约率趋势折线图", "Add 7-day fulfillment rate trend line chart"),
    tx("将当前组件切换为柱状图并按大区汇总", "Switch focused widget to bar chart grouped by region"),
    tx("紧凑重排当前看板网格布局", "Reflow dashboard grid into a compact layout"),
  ];

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-lg"
      testId="view-copilot-drawer"
      title={
        <>
          <Sparkles className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("增量改稿", "AI Patch")}</span>
          <Badge variant="outline">{dashboard.widgets.length}</Badge>
        </>
      }
    >
      <div className="space-y-4 text-xs">
        {errorMsg && (
          <div
            role="alert"
            className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-red-700 dark:text-red-300"
          >
            {errorMsg}
          </div>
        )}

        {noticeMsg && (
          <div
            data-testid="view-copilot-restore-notice"
            className="flex items-center gap-1.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-emerald-700 dark:text-emerald-300"
          >
            <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
            <span>{noticeMsg}</span>
          </div>
        )}

        {/* Focused Widget Selector & Badge */}
        <Card className="p-3 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 font-medium">
              <Crosshair className="h-3.5 w-3.5 text-xblue" />
              <span>{tx("目标组件焦点", "Target Focus")}</span>
            </div>

            {focusedWidget ? (
              <div
                className="inline-flex items-center gap-1.5"
                data-testid="view-copilot-focused-badge"
              >
                <Badge variant="xblue">
                  {focusedWidget.title ||
                    getWidgetKindLabel(focusedWidget.widget_kind, isZh)}
                </Badge>
                <button
                  type="button"
                  onClick={() => onChangeFocusedWidgetId(null)}
                  className="rounded p-0.5 text-muted-foreground hover:text-foreground cursor-pointer"
                  aria-label={tx("取消聚焦", "Clear focus")}
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
            ) : (
              <Badge
                variant="outline"
                data-testid="view-copilot-focused-badge"
              >
                {tx("整屏增量", "Full Canvas")}
              </Badge>
            )}
          </div>

          <Select
            value={focusedWidget?.id ?? ""}
            onChange={(e) =>
              onChangeFocusedWidgetId(e.target.value ? e.target.value : null)
            }
            data-testid="view-copilot-widget-select"
            className="h-8 w-full text-xs"
          >
            <option value="">
              {tx("不锁定单组件（全局增量）", "Whole dashboard (incremental)")}
            </option>
            {dashboard.widgets.map((w) => (
              <option key={w.id} value={w.id}>
                {w.title || getWidgetKindLabel(w.widget_kind, isZh)} (
                {getWidgetKindLabel(w.widget_kind, isZh)})
              </option>
            ))}
          </Select>
        </Card>

        {/* Incremental Prompt Form */}
        <Card className="p-3 space-y-2.5">
          <div className="font-medium">
            {tx("改稿指令", "Patch Instruction")}
          </div>

          <div className="flex flex-wrap gap-1.5">
            {quickPrompts.map((qp) => (
              <button
                key={qp}
                type="button"
                onClick={() => setPrompt(qp)}
                className="rounded-md border border-border bg-muted/35 hover:bg-hover-bg px-2 py-1 text-[11px] text-muted-foreground hover:text-foreground cursor-pointer text-left"
              >
                {qp}
              </button>
            ))}
          </div>

          <Textarea
            rows={3}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            placeholder={tx(
              "描述要新增、修改或重排的组件…",
              "Describe widget additions, edits, or layout reflow…"
            )}
            data-testid="view-copilot-prompt-input"
            className="text-xs"
          />

          <div className="flex justify-end">
            <Button
              type="button"
              disabled={submitting || !prompt.trim()}
              onClick={() => void handleSubmitPatch()}
              data-testid="view-copilot-submit-btn"
            >
              {submitting ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Send className="h-3.5 w-3.5" />
              )}
              {submitting
                ? tx("生成补丁…", "Patching…")
                : tx("应用增量补丁", "Apply Patch")}
            </Button>
          </div>
        </Card>

        {/* Applied Ops Summary */}
        {lastResult && (
          <Card
            className="p-3 space-y-2 border-xblue/35 bg-xblue-soft/20"
            data-testid="view-copilot-patch-summary"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-xblue">
                {tx("本次变更摘要", "Applied Patch Summary")}
              </span>
              <Badge variant="outline" className="font-mono-tech">
                #{lastResult.snapshot_id.slice(0, 8)}
              </Badge>
            </div>

            {lastResult.summary && (
              <p className="text-xs text-foreground leading-relaxed">
                {lastResult.summary}
              </p>
            )}

            <div className="space-y-1.5">
              {lastResult.applied_ops.map((op, idx) => {
                const meta = formatOpBadge(op.op);
                return (
                  <div
                    key={`${op.op}-${op.widget_id ?? idx}`}
                    data-testid={`view-copilot-op-${idx}`}
                    className="flex flex-wrap items-center justify-between gap-2 rounded border border-border bg-background px-2.5 py-1.5 text-[11px]"
                  >
                    <div className="flex items-center gap-1.5 min-w-0">
                      <Badge variant={meta.variant}>{meta.label}</Badge>
                      <span className="font-medium truncate">
                        {op.title || op.widget_id || tx("画布布局", "Layout")}
                      </span>
                    </div>
                    {op.widget_kind && (
                      <span className="font-mono-tech text-[10px] text-muted-foreground">
                        {op.widget_kind}
                      </span>
                    )}
                  </div>
                );
              })}
            </div>
          </Card>
        )}

        {/* Snapshot History & 1-Click Rollback */}
        <Card className="p-3 space-y-2.5" data-testid="view-copilot-snapshots-list">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-1.5 font-medium">
              <History className="h-3.5 w-3.5 text-xblue" />
              <span>{tx("历史改稿快照", "Version Snapshots")}</span>
              <Badge variant="outline">{snapshots.length}</Badge>
            </div>
            {loadingSnapshots && (
              <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" />
            )}
          </div>

          {snapshots.length === 0 ? (
            <EmptyState
              title={tx("暂无历史快照", "No snapshots yet")}
            />
          ) : (
            <div className="space-y-1.5 max-h-64 overflow-y-auto">
              {snapshots.map((snap) => (
                <div
                  key={snap.id}
                  data-testid={`dashboard-snapshot-row-${snap.id}`}
                  className="flex items-center justify-between gap-2 rounded border border-border bg-muted/20 px-2.5 py-2"
                >
                  <div className="min-w-0 space-y-0.5">
                    <div className="font-medium truncate">
                      {snap.reason || tx("改稿前自动快照", "Pre-patch snapshot")}
                    </div>
                    <div className="font-mono-tech text-[10px] text-muted-foreground">
                      #{snap.id.slice(0, 8)} · {fmtTime(snap.created_at)}
                    </div>
                  </div>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={restoringId !== null}
                    onClick={() => void handleRestoreSnapshot(snap.id)}
                    data-testid={`restore-dashboard-snapshot-${snap.id}`}
                  >
                    <RotateCcw
                      className={`h-3 w-3 ${
                        restoringId === snap.id ? "animate-spin" : ""
                      }`}
                    />
                    {tx("回退此版", "Restore")}
                  </Button>
                </div>
              ))}
            </div>
          )}
        </Card>
      </div>
    </Drawer>
  );
}
