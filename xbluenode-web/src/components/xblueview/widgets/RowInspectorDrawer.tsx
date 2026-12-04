import { useEffect, useMemo, useState } from "react";
import { CheckCircle2, Play, Sparkles } from "lucide-react";
import { useI18n } from "@/i18n";
import { analyticsApi } from "@/lib/api/analytics";
import type { WidgetKind } from "@/lib/api/enums";
import { xblueApi } from "@/lib/api/xblue";
import type { WidgetDataResponse, WidgetRecord } from "@/lib/api/xblueview";
import {
  Badge,
  Button,
  Card,
  Drawer,
  Input,
  Modal,
  NumberInput,
  Select,
  Switch,
} from "@/components/ui/primitives";
import {
  parseAttributionBreakdown,
  queryResultToWidgetData,
  type NormalizedQuickActionSpec,
  type NormalizedRowInspectorSpec,
  type ParsedAttributionGroup,
} from "../logic";
import { EChartsWidget } from "./EChartsWidget";

export interface RowInspectorDrawerProps {
  open: boolean;
  rowObj: Record<string, unknown> | null;
  inspectorSpec: NormalizedRowInspectorSpec;
  widgetId: string;
  isDark?: boolean;
  readOnly?: boolean;
  onClose: () => void;
  onActionSuccess?: () => void;
}

interface SchemaFieldEntry {
  readonly key: string;
  readonly label: string;
  readonly fieldType: "string" | "number" | "boolean" | "enum";
  readonly enumOptions?: string[];
}

function extractActionFields(
  schema: Record<string, unknown> | undefined,
  isZh: boolean
): SchemaFieldEntry[] {
  if (!schema || typeof schema.properties !== "object" || schema.properties === null) {
    return [
      {
        key: "note",
        label: isZh ? "备注" : "Note",
        fieldType: "string",
      },
    ];
  }
  const props = schema.properties as Record<string, unknown>;
  const entries = Object.entries(props);
  if (entries.length === 0) {
    return [
      {
        key: "note",
        label: isZh ? "备注" : "Note",
        fieldType: "string",
      },
    ];
  }
  return entries.map(([key, rawSpec]) => {
    const rec =
      typeof rawSpec === "object" && rawSpec !== null && !Array.isArray(rawSpec)
        ? (rawSpec as Record<string, unknown>)
        : {};
    const title =
      typeof rec.title === "string" && rec.title.trim().length > 0
        ? rec.title.trim()
        : key;
    if (Array.isArray(rec.enum) && rec.enum.length > 0) {
      return {
        key,
        label: title,
        fieldType: "enum",
        enumOptions: rec.enum.map((v) => String(v)),
      };
    }
    if (rec.type === "number" || rec.type === "integer") {
      return { key, label: title, fieldType: "number" };
    }
    if (rec.type === "boolean") {
      return { key, label: title, fieldType: "boolean" };
    }
    return { key, label: title, fieldType: "string" };
  });
}

function formatDeltaBadgeText(val: number): string {
  const fixed = Number(val.toFixed(2));
  return fixed >= 0 ? `+${fixed}` : `${fixed}`;
}

export function RowInspectorDrawer({
  open,
  rowObj,
  inspectorSpec,
  widgetId,
  isDark = false,
  readOnly = false,
  onClose,
  onActionSuccess,
}: RowInspectorDrawerProps) {
  const { isZh, tx, fmtNum } = useI18n();

  const [seriesData, setSeriesData] = useState<WidgetDataResponse | null>(null);
  const [seriesLoading, setSeriesLoading] = useState(false);
  const [seriesError, setSeriesError] = useState<string | null>(null);

  const [activeAction, setActiveAction] =
    useState<NormalizedQuickActionSpec | null>(null);
  const [actionInputs, setActionInputs] = useState<Record<string, unknown>>({});
  const [submittingAction, setSubmittingAction] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);

  const entityKey = useMemo(() => {
    if (!rowObj) return "";
    const raw = rowObj[inspectorSpec.entityKeyColumn];
    return raw === undefined || raw === null ? "" : String(raw).trim();
  }, [inspectorSpec.entityKeyColumn, rowObj]);

  const entityTitle = useMemo(() => {
    if (!rowObj) return "";
    const fromTitleCol = inspectorSpec.titleColumn
      ? rowObj[inspectorSpec.titleColumn]
      : undefined;
    const candidate = fromTitleCol ?? rowObj.title ?? rowObj.name ?? entityKey;
    return candidate === undefined || candidate === null
      ? entityKey
      : String(candidate).trim();
  }, [entityKey, inspectorSpec.titleColumn, rowObj]);

  const breakdown = useMemo(() => {
    if (!rowObj) return null;
    return parseAttributionBreakdown(
      rowObj[inspectorSpec.attributionColumn],
      rowObj,
      inspectorSpec
    );
  }, [inspectorSpec, rowObj]);

  useEffect(() => {
    if (!open || !entityKey || !inspectorSpec.detailSeriesSql) {
      setSeriesData(null);
      setSeriesError(null);
      setSeriesLoading(false);
      return;
    }
    let cancelled = false;
    setSeriesLoading(true);
    setSeriesError(null);
    void analyticsApi
      .runSql({
        sql: inspectorSpec.detailSeriesSql,
        params: { entity_key: entityKey },
        max_rows: 500,
      })
      .then((res) => {
        if (cancelled) return;
        setSeriesData(queryResultToWidgetData(res));
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setSeriesError(err instanceof Error ? err.message : String(err));
        setSeriesData(null);
      })
      .finally(() => {
        if (!cancelled) {
          setSeriesLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [entityKey, inspectorSpec.detailSeriesSql, open]);

  useEffect(() => {
    setActionFeedback(null);
    setActionError(null);
    setActiveAction(null);
  }, [entityKey, open]);

  const subChartWidget = useMemo<WidgetRecord>(() => {
    const resolvedKind = (inspectorSpec.detailSeriesWidgetKind ||
      "RANGE_CANDLESTICK") as WidgetKind;
    return {
      id: `${widgetId}-inspector-series`,
      tenant_id: "default",
      dashboard_id: widgetId,
      widget_kind: resolvedKind,
      title: entityTitle || entityKey,
      position: { x: 0, y: 0, w: 12, h: 6 },
      data_source: { kind: "STATIC", columns: [], rows: [] },
      encoding: inspectorSpec.seriesEncoding ?? {},
      options: inspectorSpec.seriesOptions ?? {},
      drill: [],
      refresh_mode: "MANUAL",
      refresh_seconds: 60,
      deps: {
        dataset_ids: [],
        type_names: [],
        metrics: [],
        alerts: false,
        scenario_ids: [],
      },
      created_at: "",
      updated_at: "",
    };
  }, [
    entityKey,
    entityTitle,
    inspectorSpec.detailSeriesWidgetKind,
    inspectorSpec.seriesEncoding,
    inspectorSpec.seriesOptions,
    widgetId,
  ]);

  const openQuickActionModal = (act: NormalizedQuickActionSpec) => {
    const fields = extractActionFields(act.input_schema, isZh);
    const defaults: Record<string, unknown> = {};
    for (const f of fields) {
      if (f.fieldType === "enum") {
        defaults[f.key] = f.enumOptions?.[0] ?? "";
      } else if (f.fieldType === "number") {
        defaults[f.key] = 0;
      } else if (f.fieldType === "boolean") {
        defaults[f.key] = false;
      } else {
        defaults[f.key] = "";
      }
    }
    setActionInputs(defaults);
    setActionError(null);
    setActiveAction(act);
  };

  const handleSubmitQuickAction = async () => {
    if (!activeAction || !entityKey) return;
    setSubmittingAction(true);
    setActionError(null);
    try {
      const idempotencyKey = `insp-${activeAction.action_name}-${entityKey}-${Date.now()}`;
      await xblueApi.invokeObjectAction(
        activeAction.node_type,
        entityKey,
        activeAction.action_name,
        {
          inputs: actionInputs,
          idempotency_key: idempotencyKey,
        },
        activeAction.subgraph_slug
      );
      const actionTitle = isZh ? activeAction.label_zh : activeAction.label_en;
      setActionFeedback(
        tx(`已执行：${actionTitle}`, `Executed: ${actionTitle}`)
      );
      setActiveAction(null);
      onActionSuccess?.();
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmittingAction(false);
    }
  };

  const renderGroupColumn = (group: ParsedAttributionGroup, side: "left" | "right") => (
    <Card
      className="p-3 space-y-2"
      data-testid={`inspector-column-${side}`}
    >
      <div className="flex items-center justify-between gap-2 border-b border-border-subtle pb-1.5">
        <span className="text-xs font-semibold truncate">
          {isZh ? group.titleZh : group.titleEn}
        </span>
        <Badge
          variant={
            group.subtotal > 0
              ? "success"
              : group.subtotal < 0
                ? "warning"
                : "neutral"
          }
          className="font-mono-tech tabular-nums"
        >
          {formatDeltaBadgeText(group.subtotal)}
        </Badge>
      </div>

      {group.items.length === 0 ? (
        <div className="py-3 text-center text-[11px] text-muted-foreground">
          {tx("无归因项", "No items")}
        </div>
      ) : (
        <div className="space-y-1.5">
          {group.items.map((item) => {
            if (item.isMuted) {
              return (
                <div
                  key={item.key}
                  data-testid="inspector-muted-item"
                  data-item-key={item.key}
                  className="flex items-center justify-between gap-2 rounded-md border border-border-subtle bg-muted/40 px-2.5 py-1.5 text-muted-foreground opacity-75"
                >
                  <span className="truncate text-xs">
                    {isZh ? item.labelZh : item.labelEn}
                  </span>
                  <div className="inline-flex items-center gap-2 shrink-0 font-mono-tech tabular-nums">
                    <span className="text-[11px]">-</span>
                    <Badge variant="neutral" className="font-mono-tech">
                      -
                    </Badge>
                  </div>
                </div>
              );
            }

            const isPositive = item.effectivePoints >= 0;
            return (
              <div
                key={item.key}
                data-testid={`inspector-active-item-${item.key}`}
                className="flex items-center justify-between gap-2 rounded-md border border-border-subtle bg-card px-2.5 py-1.5"
              >
                <span className="truncate text-xs text-foreground">
                  {isZh ? item.labelZh : item.labelEn}
                </span>
                <div className="inline-flex items-center gap-2 shrink-0 font-mono-tech tabular-nums">
                  <span className="text-[11px] text-muted-foreground">
                    {item.rawDisplay}
                  </span>
                  <Badge
                    variant={isPositive ? "success" : "warning"}
                    className="font-mono-tech tabular-nums"
                  >
                    {formatDeltaBadgeText(item.effectivePoints)}
                  </Badge>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );

  const actionFields = useMemo(
    () =>
      activeAction ? extractActionFields(activeAction.input_schema, isZh) : [],
    [activeAction, isZh]
  );

  return (
    <>
      <Drawer
        open={open && Boolean(rowObj)}
        onClose={onClose}
        widthClass="max-w-2xl"
        testId="row-inspector-drawer"
        closeTestId="row-inspector-close-btn"
        title={
          <div className="flex items-center gap-2 min-w-0">
            <span className="truncate">
              {entityTitle || tx("归因明细", "Attribution")}
            </span>
            {entityKey && entityKey !== entityTitle && (
              <Badge variant="outline" className="font-mono-tech">
                {entityKey}
              </Badge>
            )}
          </div>
        }
        footer={
          !readOnly && inspectorSpec.quickActions.length > 0 ? (
            <div
              className="w-full flex flex-wrap items-center justify-between gap-2"
              data-testid="inspector-quick-actions"
            >
              <div className="text-xs text-xblue truncate">
                {actionFeedback ?? ""}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {inspectorSpec.quickActions.map((act) => (
                  <Button
                    key={`${act.node_type}-${act.action_name}`}
                    type="button"
                    size="sm"
                    data-testid={`inspector-quick-action-btn-${act.action_name}`}
                    onClick={() => openQuickActionModal(act)}
                  >
                    <Play className="h-3.5 w-3.5" />
                    {isZh ? act.label_zh : act.label_en}
                  </Button>
                ))}
              </div>
            </div>
          ) : undefined
        }
      >
        {breakdown && (
          <div className="space-y-3.5">
            {/* 1. Top Summary Formula Bar */}
            <Card
              className="p-3 flex flex-wrap items-center justify-between gap-2 bg-muted/30"
              data-testid="inspector-formula-bar"
            >
              <div className="space-y-0.5">
                <div className="text-[11px] text-muted-foreground">
                  {tx("综合评分恒等式", "Composite Score Identity")}
                </div>
                <div className="font-mono-tech text-xs font-semibold tabular-nums text-foreground">
                  {breakdown.formulaText}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge
                  variant={breakdown.identityVerified ? "success" : "warning"}
                  data-testid="inspector-identity-badge"
                >
                  <CheckCircle2 className="h-3 w-3 mr-1" />
                  {breakdown.identityVerified
                    ? tx("恒等核验", "Verified")
                    : tx("偏差预警", "Drift")}
                </Badge>
                {breakdown.riskBadges.map((rb) => (
                  <Badge key={rb} variant="outline">
                    {rb}
                  </Badge>
                ))}
              </div>
            </Card>

            {/* 2. Dual-Column Attribution Pills */}
            <div
              className="grid grid-cols-1 md:grid-cols-2 gap-3"
              data-testid="inspector-attribution-columns"
            >
              {renderGroupColumn(breakdown.leftGroup, "left")}
              {renderGroupColumn(breakdown.rightGroup, "right")}
            </div>

            {/* Optional Top SHAP / Feature Contributions */}
            {breakdown.shapFeatures.length > 0 && (
              <Card
                className="p-3 space-y-2"
                data-testid="inspector-shap-features"
              >
                <div className="flex items-center gap-1.5 text-xs font-semibold">
                  <Sparkles className="h-3.5 w-3.5 text-xblue" />
                  <span>{tx("模型特征贡献", "Feature Contributions")}</span>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {breakdown.shapFeatures.map((sf) => (
                    <Badge
                      key={sf.key}
                      variant={sf.contribution >= 0 ? "xblue" : "warning"}
                      className="gap-1.5 font-mono-tech tabular-nums"
                    >
                      <span className="font-sans">
                        {isZh ? sf.labelZh : sf.labelEn}
                      </span>
                      <span>
                        {sf.contribution >= 0 ? "+" : ""}
                        {fmtNum(sf.contribution, 3)}
                      </span>
                    </Badge>
                  ))}
                </div>
              </Card>
            )}

            {/* 3. Embedded Temporal Sub-Chart */}
            {inspectorSpec.detailSeriesSql && (
              <Card
                className="p-3 space-y-2"
                data-testid="inspector-subchart"
              >
                <div className="flex items-center justify-between gap-2 text-xs font-semibold">
                  <span>{tx("关联时序轨迹", "Entity Temporal Series")}</span>
                  <Badge variant="outline" className="font-mono-tech">
                    {entityKey}
                  </Badge>
                </div>
                {seriesLoading ? (
                  <div className="h-52 flex items-center justify-center text-xs text-muted-foreground">
                    {tx("加载中…", "Loading…")}
                  </div>
                ) : seriesError ? (
                  <div className="rounded border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300">
                    {seriesError}
                  </div>
                ) : (
                  <div className="h-56 w-full">
                    <EChartsWidget
                      widget={subChartWidget}
                      data={seriesData}
                      isDark={isDark}
                    />
                  </div>
                )}
              </Card>
            )}
          </div>
        )}
      </Drawer>

      {/* Quick Action Parameter Modal */}
      <Modal
        open={Boolean(activeAction)}
        onClose={() => setActiveAction(null)}
        testId="inspector-action-modal"
        maxWidthClass="max-w-md"
        title={
          activeAction
            ? isZh
              ? activeAction.label_zh
              : activeAction.label_en
            : tx("执行动作", "Run Action")
        }
        footer={
          <>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={submittingAction}
              onClick={() => setActiveAction(null)}
            >
              {tx("取消", "Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              data-testid="inspector-action-submit-btn"
              disabled={submittingAction}
              onClick={() => void handleSubmitQuickAction()}
            >
              {submittingAction
                ? tx("执行中…", "Running…")
                : tx("执行", "Execute")}
            </Button>
          </>
        }
      >
        <div className="space-y-3 text-xs">
          <div className="flex items-center justify-between rounded bg-muted/40 px-2.5 py-1.5">
            <span className="text-muted-foreground">
              {tx("目标对象", "Target")}
            </span>
            <span className="font-mono-tech font-semibold">
              {activeAction?.node_type}:{entityKey}
            </span>
          </div>

          {actionError && (
            <div className="rounded border border-red-500/40 bg-red-500/10 px-2.5 py-1.5 text-xs text-red-700 dark:text-red-300">
              {actionError}
            </div>
          )}

          {actionFields.map((field) => (
            <div key={field.key} className="space-y-1">
              <label className="block font-medium">{field.label}</label>
              {field.fieldType === "enum" ? (
                <Select
                  data-testid={`inspector-action-input-${field.key}`}
                  value={String(actionInputs[field.key] ?? "")}
                  onChange={(e) =>
                    setActionInputs((prev) => ({
                      ...prev,
                      [field.key]: e.target.value,
                    }))
                  }
                  className="w-full"
                >
                  {(field.enumOptions ?? []).map((opt) => (
                    <option key={opt} value={opt}>
                      {opt}
                    </option>
                  ))}
                </Select>
              ) : field.fieldType === "number" ? (
                <NumberInput
                  data-testid={`inspector-action-input-${field.key}`}
                  value={
                    typeof actionInputs[field.key] === "number"
                      ? (actionInputs[field.key] as number)
                      : 0
                  }
                  onChange={(next) =>
                    setActionInputs((prev) => ({
                      ...prev,
                      [field.key]: next,
                    }))
                  }
                />
              ) : field.fieldType === "boolean" ? (
                <div className="pt-0.5">
                  <Switch
                    data-testid={`inspector-action-input-${field.key}`}
                    checked={Boolean(actionInputs[field.key])}
                    onCheckedChange={(next) =>
                      setActionInputs((prev) => ({
                        ...prev,
                        [field.key]: next,
                      }))
                    }
                    aria-label={field.label}
                  />
                </div>
              ) : (
                <Input
                  data-testid={`inspector-action-input-${field.key}`}
                  value={String(actionInputs[field.key] ?? "")}
                  onChange={(e) =>
                    setActionInputs((prev) => ({
                      ...prev,
                      [field.key]: e.target.value,
                    }))
                  }
                  placeholder={field.key}
                />
              )}
            </div>
          ))}
        </div>
      </Modal>
    </>
  );
}
