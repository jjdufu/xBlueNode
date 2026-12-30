import { useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import {
  BarChart3,
  Hash,
  LineChart,
  PieChart,
  Sparkles,
  Table2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import type { ChartSuggestion, QueryColumn } from "@/lib/api/analytics";
import type { DataType } from "@/lib/api/enums";
import {
  CHART_BAR_MAX_WIDTH,
  CHART_LINE_SMOOTH,
  CHART_SYMBOL_SIZE,
  VERTICAL_BAR_BORDER_RADIUS,
  buildLinearAreaGradient,
  enhanceClientEChartsOption,
  getChartPalette,
  getChartSurfaceTokens,
} from "@/lib/chartTheme";
import { useTheme } from "@/lib/theme";
import { Badge, Select } from "@/components/ui/primitives";

export type SupportedChartKind =
  | "BAR_CHART"
  | "LINE_CHART"
  | "PIE_CHART"
  | "KPI_CARD"
  | "TABLE";

export interface ChartPanelProps {
  columns: QueryColumn[];
  rows: Record<string, unknown>[];
  suggestion?: ChartSuggestion | null;
  testId?: string;
}

const NUMERIC_DATA_TYPES: ReadonlySet<DataType> = new Set([
  "INT64",
  "FLOAT64",
  "DECIMAL",
]);

const TEMPORAL_DATA_TYPES: ReadonlySet<DataType> = new Set([
  "DATE",
  "TIMESTAMP",
]);

const PREFERRED_MEASURE_RE =
  /amount|total|revenue|value|qty|quantity|price|cost|profit|sales|paid|balance|inventory|demand|output|count|cnt|sum|avg|score|metric|ratio|rate/i;

function formatAxisCategoryLabel(raw: string): string {
  const isoMatch = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2}))?/.exec(
    raw.trim()
  );
  if (!isoMatch) return raw;
  return `${isoMatch[2]}-${isoMatch[3]} ${isoMatch[4]}:${isoMatch[5]}`;
}

function isIdentifierLikeColumn(colName: string): boolean {
  const lower = colName.toLowerCase().trim();
  return (
    lower === "id" ||
    lower === "pk" ||
    lower.endsWith("_id") ||
    lower.startsWith("id_") ||
    lower.endsWith("_key") ||
    lower.endsWith("_code") ||
    lower.endsWith("_no") ||
    lower === "ordinal" ||
    lower === "version" ||
    lower.endsWith("_version")
  );
}

function parseNumericCell(val: unknown): number | null {
  if (typeof val === "number") {
    return Number.isFinite(val) ? val : null;
  }
  if (typeof val === "string") {
    const cleaned = val.replace(/,/g, "").trim();
    if (!cleaned) return null;
    const parsed = Number(cleaned);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function isSupportedChartKind(
  kind: string | undefined
): kind is SupportedChartKind {
  return (
    kind === "BAR_CHART" ||
    kind === "LINE_CHART" ||
    kind === "PIE_CHART" ||
    kind === "KPI_CARD" ||
    kind === "TABLE"
  );
}

export function ChartPanel({
  columns,
  rows,
  suggestion = null,
  testId = "analytics-chart-panel",
}: ChartPanelProps) {
  const { isZh, tx, tEnum, fmtNum } = useI18n();
  const { isDark } = useTheme();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const chartRef = useRef<echarts.ECharts | null>(null);

  const [manualKind, setManualKind] = useState<SupportedChartKind | null>(null);
  const [manualXField, setManualXField] = useState<string>("");
  const [manualYField, setManualYField] = useState<string>("");

  const chartKindOptions: ReadonlyArray<{
    kind: SupportedChartKind;
    label: string;
    icon: typeof BarChart3;
  }> = [
    { kind: "BAR_CHART", label: tx("柱状", "Bar"), icon: BarChart3 },
    { kind: "LINE_CHART", label: tx("折线", "Line"), icon: LineChart },
    { kind: "PIE_CHART", label: tx("饼图", "Pie"), icon: PieChart },
    { kind: "KPI_CARD", label: tx("指标", "KPI"), icon: Hash },
    { kind: "TABLE", label: tx("表格", "Table"), icon: Table2 },
  ];

  const schemaSignature = useMemo(
    () =>
      `${columns.map((c) => `${c.name}:${c.data_type}`).join("|")}::${
        suggestion?.kind ?? ""
      }::${suggestion?.x_field ?? ""}::${(suggestion?.y_fields ?? []).join(",")}`,
    [columns, suggestion]
  );

  useEffect(() => {
    setManualKind(null);
    setManualXField("");
    setManualYField("");
  }, [schemaSignature]);

  const numericColumns = useMemo(() => {
    return columns.filter((col) => {
      if (NUMERIC_DATA_TYPES.has(col.data_type)) return true;
      for (let i = 0; i < Math.min(rows.length, 10); i += 1) {
        const sample = rows[i]?.[col.name];
        if (sample !== null && sample !== undefined) {
          return parseNumericCell(sample) !== null;
        }
      }
      return false;
    });
  }, [columns, rows]);

  const measureColumns = useMemo(
    () => numericColumns.filter((col) => !isIdentifierLikeColumn(col.name)),
    [numericColumns]
  );

  const temporalColumns = useMemo(() => {
    return columns.filter(
      (col) =>
        TEMPORAL_DATA_TYPES.has(col.data_type) ||
        /date|time|month|day|period|ts|created_at|updated_at/i.test(col.name)
    );
  }, [columns]);

  const recommendedKind = useMemo<SupportedChartKind>(() => {
    if (suggestion && isSupportedChartKind(suggestion.kind)) {
      return suggestion.kind;
    }
    if (columns.length === 0 || rows.length === 0) {
      return "BAR_CHART";
    }
    const effectiveMeasureCount =
      measureColumns.length > 0 ? measureColumns.length : numericColumns.length;
    if (
      rows.length === 1 &&
      effectiveMeasureCount >= 1 &&
      columns.length <= 2
    ) {
      return "KPI_CARD";
    }
    if (temporalColumns.length >= 1 && measureColumns.length >= 1) {
      return "LINE_CHART";
    }
    if (measureColumns.length >= 1) {
      return "BAR_CHART";
    }
    return "TABLE";
  }, [
    columns.length,
    measureColumns.length,
    numericColumns.length,
    rows.length,
    suggestion,
    temporalColumns.length,
  ]);

  const activeKind: SupportedChartKind = manualKind ?? recommendedKind;

  const defaultXField = useMemo(() => {
    if (
      suggestion?.x_field &&
      columns.some((c) => c.name === suggestion.x_field)
    ) {
      return suggestion.x_field;
    }
    if (temporalColumns[0]) return temporalColumns[0].name;
    const categoricalNonId = columns.find(
      (c) =>
        !numericColumns.some((n) => n.name === c.name) &&
        !isIdentifierLikeColumn(c.name)
    );
    if (categoricalNonId) return categoricalNonId.name;
    const nonNumeric = columns.find(
      (c) => !numericColumns.some((n) => n.name === c.name)
    );
    return nonNumeric?.name ?? columns[0]?.name ?? "";
  }, [columns, numericColumns, suggestion, temporalColumns]);

  const defaultYField = useMemo(() => {
    const suggestedY = suggestion?.y_fields?.[0];
    if (suggestedY && columns.some((c) => c.name === suggestedY)) {
      return suggestedY;
    }
    const nonXMeasures = measureColumns.filter((c) => c.name !== defaultXField);
    const preferredMeasure = nonXMeasures.find((c) =>
      PREFERRED_MEASURE_RE.test(c.name)
    );
    if (preferredMeasure) return preferredMeasure.name;
    if (nonXMeasures[0]) return nonXMeasures[0].name;
    if (measureColumns[0]) return measureColumns[0].name;

    const fallbackNumeric = numericColumns.find(
      (c) => c.name !== defaultXField
    );
    return (
      fallbackNumeric?.name ??
      numericColumns[0]?.name ??
      columns[columns.length - 1]?.name ??
      ""
    );
  }, [columns, defaultXField, measureColumns, numericColumns, suggestion]);

  const xField =
    manualXField && columns.some((c) => c.name === manualXField)
      ? manualXField
      : defaultXField;
  const yField =
    manualYField && columns.some((c) => c.name === manualYField)
      ? manualYField
      : defaultYField;

  const hasData = columns.length > 0 && rows.length > 0;

  const isCanvasChart =
    (activeKind === "BAR_CHART" ||
      activeKind === "LINE_CHART" ||
      activeKind === "PIE_CHART") &&
    hasData;

  useEffect(() => {
    if (!isCanvasChart) {
      if (chartRef.current) {
        try {
          if (!chartRef.current.isDisposed()) {
            chartRef.current.dispose();
          }
        } catch {
          // Ignore ZRender dispose error
        }
        chartRef.current = null;
      }
      return;
    }

    const el = containerRef.current;
    if (!el) return;

    const chart = echarts.init(el);
    chartRef.current = chart;

    const handleResize = () => {
      if (chartRef.current && !chartRef.current.isDisposed()) {
        try {
          chartRef.current.resize();
        } catch {
          // Ignore transient ECharts resize error
        }
      }
    };

    const resizeObserver = new ResizeObserver(handleResize);
    resizeObserver.observe(el);
    window.addEventListener("resize", handleResize);

    return () => {
      window.removeEventListener("resize", handleResize);
      resizeObserver.disconnect();
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore ZRender unmount error
      }
      chartRef.current = null;
    };
  }, [isCanvasChart]);

  useEffect(() => {
    const chart = chartRef.current;
    if (!chart || chart.isDisposed() || !isCanvasChart) return;

    const palette = getChartPalette(isDark);
    const surface = getChartSurfaceTokens(isDark);
    const accentBlue = palette[0] ?? (isDark ? "#3b82f6" : "#2563eb");

    const slicedRows = rows.slice(0, 50);
    const categories = slicedRows.map((r, i) => {
      const raw = xField ? r[xField] : i + 1;
      if (raw === null || raw === undefined) return "NULL";
      return formatAxisCategoryLabel(String(raw));
    });
    const values = slicedRows.map((r) => {
      const raw = yField ? r[yField] : 0;
      return parseNumericCell(raw) ?? 0;
    });

    let baseOption: Record<string, unknown>;

    if (activeKind === "PIE_CHART") {
      const rawItems = categories.map((name, idx) => ({
        name: name.length > 22 ? `${name.slice(0, 19)}…` : name,
        value: values[idx] ?? 0,
      }));
      const sorted = [...rawItems].sort((a, b) => b.value - a.value);
      const pieItems =
        sorted.length > 6
          ? [
              ...sorted.slice(0, 5),
              {
                name: tx("其他", "Others"),
                value: sorted.slice(5).reduce((acc, it) => acc + it.value, 0),
              },
            ]
          : sorted;

      baseOption = {
        color: palette,
        tooltip: {
          trigger: "item",
        },
        legend: {
          type: "scroll",
          bottom: 2,
          left: 8,
          right: 8,
          textStyle: { color: surface.subtext, fontSize: 10 },
        },
        series: [
          {
            name: yField || tx("指标", "Value"),
            type: "pie",
            radius: ["34%", "56%"],
            center: ["50%", "42%"],
            label: {
              color: surface.text,
              fontSize: 10,
              overflow: "truncate",
              width: 90,
            },
            labelLine: { length: 8, length2: 6 },
            data: pieItems,
          },
        ],
      };
    } else {
      baseOption = {
        grid: {
          top: 24,
          right: 16,
          bottom: 28,
          left: 28,
          containLabel: true,
        },
        tooltip: {
          trigger: "axis",
        },
        xAxis: {
          type: "category",
          data: categories,
          axisLine: { lineStyle: { color: surface.axisLine } },
          axisLabel: {
            color: surface.subtext,
            fontSize: 10,
            interval: "auto",
            hideOverlap: true,
            alignMinLabel: "left",
            rotate: categories.length > 10 ? 20 : 0,
          },
        },
        yAxis: {
          type: "value",
          splitLine: { lineStyle: { color: surface.splitLine, type: "dashed" } },
          axisLabel: { color: surface.subtext, fontSize: 10 },
        },
        series: [
          activeKind === "LINE_CHART"
            ? {
                name: yField || tx("指标", "Value"),
                type: "line",
                smooth: CHART_LINE_SMOOTH,
                symbolSize: CHART_SYMBOL_SIZE,
                data: values,
                lineStyle: { color: accentBlue, width: 2 },
                itemStyle: { color: accentBlue },
                areaStyle: { color: buildLinearAreaGradient(accentBlue) },
              }
            : {
                name: yField || tx("指标", "Value"),
                type: "bar",
                barMaxWidth: CHART_BAR_MAX_WIDTH,
                data: values,
                itemStyle: {
                  color: accentBlue,
                  borderRadius: [...VERTICAL_BAR_BORDER_RADIUS],
                },
              },
        ],
      };
    }

    const enhanced = enhanceClientEChartsOption(baseOption, {
      isDark,
      locale: isZh ? "zh" : "en",
    });

    try {
      chart.setOption(enhanced as echarts.EChartsOption, true);
      chart.resize();
    } catch {
      // Ignore transient ZRender draw error
    }
  }, [activeKind, isCanvasChart, isDark, isZh, rows, tx, xField, yField]);

  const kpiSummary = useMemo(() => {
    if (!hasData) return null;
    const targetCol = yField || columns[0]?.name || "";
    const firstVal = rows[0]?.[targetCol];
    const parsedNum = parseNumericCell(firstVal);
    const displayValue =
      firstVal === null || firstVal === undefined
        ? "NULL"
        : parsedNum !== null && !isIdentifierLikeColumn(targetCol)
          ? fmtNum(parsedNum, 2)
          : String(firstVal);
    return {
      label: suggestion?.title || targetCol || tx("指标值", "Value"),
      value: displayValue,
      subLabel:
        rows.length > 1
          ? tx(
              `首行数值 · 共 ${fmtNum(rows.length, 0)} 行`,
              `First row · ${fmtNum(rows.length, 0)} rows`
            )
          : tx("单值聚合结果", "Single aggregated value"),
    };
  }, [columns, fmtNum, hasData, rows, suggestion, tx, yField]);

  return (
    <div
      className="flex h-full flex-col rounded-md border border-border bg-card overflow-hidden"
      data-testid={testId}
    >
      {/* Chart Header & Switcher */}
      <div className="shrink-0 border-b border-border bg-muted/25 px-3 py-2 text-xs space-y-1.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <Sparkles className="h-3.5 w-3.5 text-xblue shrink-0" />
            <span className="font-medium truncate">
              {suggestion?.title || tx("图表分析", "Chart View")}
            </span>
            {hasData && (
              <Badge variant="xblue" data-testid="chart-recommended-badge">
                {tx("推荐", "Suggested")} {tEnum(recommendedKind)}
              </Badge>
            )}
          </div>

          <div className="inline-flex items-center rounded border border-border bg-background p-0.5 shrink-0">
            {chartKindOptions.map((opt) => {
              const Icon = opt.icon;
              const selected = activeKind === opt.kind;
              return (
                <button
                  key={opt.kind}
                  type="button"
                  onClick={() => setManualKind(opt.kind)}
                  data-testid={`chart-kind-${opt.kind}`}
                  className={`inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium whitespace-nowrap shrink-0 transition-colors cursor-pointer ${
                    selected
                      ? "bg-xblue-soft text-xblue"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                >
                  <Icon className="h-3 w-3 shrink-0" />
                  <span>{opt.label}</span>
                </button>
              );
            })}
          </div>
        </div>

        {hasData &&
          columns.length > 1 &&
          (activeKind === "BAR_CHART" ||
            activeKind === "LINE_CHART" ||
            activeKind === "PIE_CHART") && (
            <div className="flex items-center gap-1.5 text-[11px]">
              <span className="text-muted-foreground">X:</span>
              <Select
                value={xField}
                onChange={(e) => setManualXField(e.target.value)}
                className="h-7 max-w-[140px] px-2 font-mono-tech text-[11px]"
                data-testid="chart-x-select"
              >
                {columns.map((c) => (
                  <option key={c.name} value={c.name}>
                    {c.name}
                  </option>
                ))}
              </Select>
              <span className="text-muted-foreground ml-1">Y:</span>
              <Select
                value={yField}
                onChange={(e) => setManualYField(e.target.value)}
                className="h-7 max-w-[140px] px-2 font-mono-tech text-[11px]"
                data-testid="chart-y-select"
              >
                {columns.map((c) => (
                  <option key={c.name} value={c.name}>
                    {c.name}
                  </option>
                ))}
              </Select>
            </div>
          )}
      </div>

      {/* Chart Content */}
      {!hasData ? (
        <div
          key="chart-empty"
          className="flex flex-1 min-h-[180px] flex-col items-center justify-center gap-1.5 px-4 text-xs text-muted-foreground"
        >
          <BarChart3 className="h-5 w-5 text-muted-foreground/45" />
          <span>{tx("暂无可绘制数据", "No data to visualize")}</span>
        </div>
      ) : activeKind === "KPI_CARD" && kpiSummary ? (
        <div
          key="chart-kpi"
          className="flex flex-1 min-h-[180px] flex-col items-center justify-center gap-2 p-6 text-center"
          data-testid="chart-kpi-card"
        >
          <span className="font-mono-tech text-xs uppercase tracking-wider text-muted-foreground">
            {kpiSummary.label}
          </span>
          <span className="font-mono-tech text-3xl font-semibold tracking-tight text-xblue">
            {kpiSummary.value}
          </span>
          <span className="text-[11px] text-muted-foreground">
            {kpiSummary.subLabel}
          </span>
        </div>
      ) : activeKind === "TABLE" ? (
        <div
          key="chart-table"
          className="flex-1 min-h-[180px] overflow-auto"
          data-testid="chart-compact-table"
        >
          <table className="w-full border-collapse text-left text-xs">
            <thead className="sticky top-0 bg-muted border-b border-border">
              <tr>
                {columns.map((c) => (
                  <th
                    key={c.name}
                    className="px-2.5 py-1.5 font-mono-tech text-[11px] font-medium whitespace-nowrap"
                  >
                    {c.name}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.slice(0, 15).map((r, rIdx) => (
                <tr
                  key={rIdx}
                  className="border-b border-border last:border-b-0"
                >
                  {columns.map((c) => (
                    <td
                      key={c.name}
                      className="px-2.5 py-1 font-mono-tech text-[11px] truncate max-w-[200px]"
                    >
                      {r[c.name] === null || r[c.name] === undefined
                        ? "NULL"
                        : String(r[c.name])}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div
          key="chart-echarts"
          className="flex-1 min-h-[220px] w-full p-2"
          data-testid="chart-echarts-canvas"
        >
          <div ref={containerRef} className="h-full w-full min-h-[200px]" />
        </div>
      )}
    </div>
  );
}
