import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import { useI18n } from "@/i18n";
import type { WidgetDataResponse, WidgetRecord } from "@/lib/api/xblueview";
import { enhanceClientEChartsOption } from "@/lib/chartTheme";
import { useTheme } from "@/lib/theme";
import { Badge } from "@/components/ui/primitives";
import { buildEChartsOption } from "../logic";
import {
  buildColumnIndexMap,
  getCell,
  readNumber,
  readString,
  toNumericValue,
} from "../utils";

export interface EChartsWidgetProps {
  widget: WidgetRecord;
  data: WidgetDataResponse | null;
  isDark?: boolean;
  nodeLabelMap?: Readonly<Record<string, string>>;
  onDataPointClick?: (field: string, value: unknown) => void;
}

function extractClickValue(params: echarts.ECElementEvent): unknown {
  if (typeof params.data === "object" && params.data !== null) {
    const rec = params.data as Record<string, unknown>;
    if (typeof rec.nodeId === "string" && rec.nodeId.trim().length > 0) {
      return rec.nodeId;
    }
  }
  if (params.name && params.name.trim().length > 0) {
    return params.name;
  }
  if (typeof params.data === "object" && params.data !== null) {
    const rec = params.data as Record<string, unknown>;
    if ("name" in rec) return rec.name;
  }
  return params.value;
}

interface ConformalBandInfo {
  lowerData: Array<number | null>;
  diffData: Array<number | null>;
  coverageRatio: number | null;
  coverageSource: "empirical" | "nominal" | "band";
}

function extractConformalBandInfo(
  widget: WidgetRecord,
  data: WidgetDataResponse | null
): ConformalBandInfo | null {
  if (widget.widget_kind !== "LINE_CHART" || !data || data.rows.length === 0) {
    return null;
  }
  const colMap = buildColumnIndexMap(data);
  const lowerIdx = colMap.get("pred_lower");
  const upperIdx = colMap.get("pred_upper");
  if (lowerIdx === undefined || upperIdx === undefined) {
    return null;
  }

  const lowerData: Array<number | null> = [];
  const diffData: Array<number | null> = [];
  let validPairs = 0;

  for (const row of data.rows) {
    const lo = toNumericValue(row[lowerIdx]);
    const hi = toNumericValue(row[upperIdx]);
    if (lo !== null && hi !== null) {
      const minVal = Math.min(lo, hi);
      const maxVal = Math.max(lo, hi);
      lowerData.push(minVal);
      diffData.push(Number((maxVal - minVal).toFixed(6)));
      validPairs += 1;
    } else {
      lowerData.push(null);
      diffData.push(null);
    }
  }

  if (validPairs === 0) {
    return null;
  }

  const optCov =
    readNumber(widget.options, "empirical_coverage") ??
    readNumber(widget.options, "conformal_coverage");
  if (optCov !== undefined) {
    const normalized = optCov > 1 && optCov <= 100 ? optCov / 100 : optCov;
    return {
      lowerData,
      diffData,
      coverageRatio: Math.max(0, Math.min(1, normalized)),
      coverageSource: "empirical",
    };
  }

  const covColIdx = colMap.get("empirical_coverage");
  if (covColIdx !== undefined) {
    for (const row of data.rows) {
      const cellCov = toNumericValue(row[covColIdx]);
      if (cellCov !== null) {
        const normalized = cellCov > 1 && cellCov <= 100 ? cellCov / 100 : cellCov;
        return {
          lowerData,
          diffData,
          coverageRatio: Math.max(0, Math.min(1, normalized)),
          coverageSource: "empirical",
        };
      }
    }
  }

  const actualIdx =
    colMap.get("actual") ?? colMap.get("y_true") ?? colMap.get("observed");
  if (actualIdx !== undefined) {
    let evaluated = 0;
    let covered = 0;
    data.rows.forEach((row, idx) => {
      const actual = toNumericValue(row[actualIdx]);
      const lo = lowerData[idx];
      const diff = diffData[idx];
      if (actual !== null && lo !== null && diff !== null) {
        evaluated += 1;
        if (actual >= lo && actual <= lo + diff) {
          covered += 1;
        }
      }
    });
    if (evaluated > 0) {
      return {
        lowerData,
        diffData,
        coverageRatio: covered / evaluated,
        coverageSource: "empirical",
      };
    }
  }

  const alpha = readNumber(widget.options, "conformal_alpha");
  if (alpha !== undefined && alpha > 0 && alpha < 1) {
    return {
      lowerData,
      diffData,
      coverageRatio: 1 - alpha,
      coverageSource: "nominal",
    };
  }

  return {
    lowerData,
    diffData,
    coverageRatio: null,
    coverageSource: "band",
  };
}

export function EChartsWidget({
  widget,
  data,
  isDark,
  nodeLabelMap,
  onDataPointClick,
}: EChartsWidgetProps) {
  const { isZh, tx } = useI18n();
  const { isDark: themeDark } = useTheme();
  const effectiveDark = isDark ?? themeDark;

  const containerRef = useRef<HTMLDivElement | null>(null);
  const chartRef = useRef<echarts.ECharts | null>(null);
  const clickHandlerRef = useRef(onDataPointClick);
  const [hitPointsJson, setHitPointsJson] = useState<string>("{}");

  useEffect(() => {
    clickHandlerRef.current = onDataPointClick;
  }, [onDataPointClick]);

  const conformalInfo = useMemo(
    () => extractConformalBandInfo(widget, data),
    [data, widget]
  );

  const computed = useMemo(() => {
    if (!data) return null;
    let effectiveEncoding = widget.encoding;
    if (conformalInfo && !widget.encoding?.y) {
      const colMap = buildColumnIndexMap(data);
      const preferredMain = ["y_hat", "forecast", "value", "y"].find((k) =>
        colMap.has(k)
      );
      if (preferredMain) {
        effectiveEncoding = {
          ...(widget.encoding ?? {}),
          y: [preferredMain],
        };
      }
    }
    const base = buildEChartsOption({
      kind: widget.widget_kind,
      title: widget.title,
      encoding: effectiveEncoding,
      options: widget.options,
      data,
      isDark: effectiveDark,
      locale: isZh ? "zh" : "en",
      nodeLabelMap,
    });
    const enhanced = enhanceClientEChartsOption(base.option, {
      isDark: effectiveDark,
      locale: isZh ? "zh" : "en",
      chartKind: widget.widget_kind,
      unit: readString(widget.options, "unit"),
      decimals: readNumber(widget.options, "decimals"),
      markLineValue: readNumber(widget.options, "mark_line_value") ?? null,
      markLineLabel: readString(widget.options, "mark_line_label"),
    });

    if (conformalInfo && Array.isArray(enhanced.series)) {
      const bandLabel = tx("共形置信带", "Conformal Band");
      const baseSeries: Record<string, unknown> = {
        name: "__conformal_lower_base",
        type: "line",
        stack: "conformal_band",
        stackStrategy: "all",
        smooth: 0.25,
        symbol: "none",
        silent: true,
        lineStyle: { opacity: 0 },
        itemStyle: { opacity: 0 },
        tooltip: { show: false },
        z: 1,
        data: conformalInfo.lowerData,
      };
      const diffSeries: Record<string, unknown> = {
        name: bandLabel,
        type: "line",
        stack: "conformal_band",
        stackStrategy: "all",
        smooth: 0.25,
        symbol: "none",
        silent: true,
        lineStyle: {
          width: 1,
          type: "dashed",
          color: effectiveDark
            ? "rgba(96, 165, 250, 0.55)"
            : "rgba(37, 99, 235, 0.45)",
        },
        itemStyle: {
          color: effectiveDark ? "#3b82f6" : "#2563eb",
        },
        areaStyle: {
          color: effectiveDark
            ? "rgba(59, 130, 246, 0.22)"
            : "rgba(37, 99, 235, 0.16)",
        },
        tooltip: { show: false },
        z: 1,
        data: conformalInfo.diffData,
      };
      const existingSeries = enhanced.series.map((item) => {
        if (typeof item === "object" && item !== null) {
          return { ...(item as Record<string, unknown>), z: 3 };
        }
        return item;
      });
      enhanced.series = [baseSeries, diffSeries, ...existingSeries];

      const visibleLegendNames = [
        ...existingSeries
          .map((s) =>
            typeof s === "object" &&
            s !== null &&
            typeof (s as Record<string, unknown>).name === "string"
              ? ((s as Record<string, unknown>).name as string)
              : null
          )
          .filter((name): name is string => Boolean(name)),
        bandLabel,
      ];
      if (
        typeof enhanced.legend === "object" &&
        enhanced.legend !== null &&
        !Array.isArray(enhanced.legend)
      ) {
        enhanced.legend = {
          ...(enhanced.legend as Record<string, unknown>),
          data: visibleLegendNames,
        };
      } else {
        enhanced.legend = {
          top: 0,
          type: "scroll",
          data: visibleLegendNames,
          textStyle: {
            color: effectiveDark ? "#b8c7dc" : "#71717a",
            fontSize: 11,
          },
        };
      }
    }

    return {
      clickField: base.clickField,
      option: enhanced,
    };
  }, [conformalInfo, data, effectiveDark, isZh, nodeLabelMap, tx, widget]);

  const clickFieldRef = useRef("value");
  const rawCategoriesRef = useRef<string[]>([]);
  const rawPrimaryValuesRef = useRef<number[]>([]);
  useEffect(() => {
    if (computed) {
      clickFieldRef.current = computed.clickField;
    }
    if (data && computed) {
      const colMap = buildColumnIndexMap(data);
      rawCategoriesRef.current = data.rows.map((r) => {
        const raw = getCell(r, colMap, computed.clickField, 0);
        return raw === undefined || raw === null ? "" : String(raw).trim();
      });
      rawPrimaryValuesRef.current = data.rows.map((r) => {
        const rawVal = r.length > 1 ? r[1] : r[0];
        return toNumericValue(rawVal) ?? 0;
      });
    } else {
      rawCategoriesRef.current = [];
      rawPrimaryValuesRef.current = [];
    }
  }, [computed, data]);

  const refreshHitPoints = useCallback(() => {
    const chart = chartRef.current;
    if (!chart || chart.isDisposed()) return;
    const rawCats = rawCategoriesRef.current;
    const rawVals = rawPrimaryValuesRef.current;
    if (rawCats.length === 0 || rawCats.length > 32) {
      setHitPointsJson("{}");
      return;
    }
    const pts: Record<string, [number, number]> = {};
    rawCats.forEach((cat, idx) => {
      if (!cat || cat in pts) return;
      try {
        const yVal = rawVals[idx] ?? 0;
        const topPx = chart.convertToPixel(
          { xAxisIndex: 0, yAxisIndex: 0 },
          [idx, yVal]
        );
        const basePx = chart.convertToPixel(
          { xAxisIndex: 0, yAxisIndex: 0 },
          [idx, 0]
        );
        if (
          Array.isArray(topPx) &&
          Array.isArray(basePx) &&
          typeof topPx[0] === "number" &&
          typeof topPx[1] === "number" &&
          typeof basePx[1] === "number" &&
          Number.isFinite(topPx[0]) &&
          Number.isFinite(topPx[1]) &&
          Number.isFinite(basePx[1])
        ) {
          pts[cat] = [
            Math.round(topPx[0]),
            Math.round((topPx[1] + basePx[1]) / 2),
          ];
        }
      } catch {
        // Non-cartesian chart types (e.g. pie/gauge) skip axis pixel conversion
      }
    });
    setHitPointsJson(JSON.stringify(pts));
  }, []);

  const hasChartData = Boolean(
    data && (data.rows.length > 0 || widget.widget_kind === "GAUGE")
  );

  useEffect(() => {
    if (!hasChartData) return;
    const el = containerRef.current;
    if (!el) return;

    const chart = echarts.init(el, undefined, {
      width: el.clientWidth > 0 ? el.clientWidth : 320,
      height: el.clientHeight > 0 ? el.clientHeight : 180,
    });
    chartRef.current = chart;

    chart.on("click", (params) => {
      const idx =
        typeof params.dataIndex === "number" ? params.dataIndex : -1;
      const rawCat = idx >= 0 ? rawCategoriesRef.current[idx] : undefined;
      const val =
        rawCat && rawCat.length > 0 ? rawCat : extractClickValue(params);
      if (val !== undefined && val !== null) {
        clickHandlerRef.current?.(clickFieldRef.current, val);
      }
    });

    chart.on("finished", () => {
      refreshHitPoints();
    });

    const ro = new ResizeObserver(() => {
      if (!chart.isDisposed() && el.clientWidth > 0 && el.clientHeight > 0) {
        try {
          chart.resize({ width: el.clientWidth, height: el.clientHeight });
          refreshHitPoints();
        } catch {
          // Ignore transient ZRender resize errors during layout transitions
        }
      }
    });
    ro.observe(el);

    return () => {
      ro.disconnect();
      chartRef.current = null;
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore ZRender 0x0 canvas dispose error during unmount
      }
    };
  }, [hasChartData, refreshHitPoints]);

  useEffect(() => {
    const chart = chartRef.current;
    if (!chart || chart.isDisposed() || !computed) return;
    try {
      chart.setOption(computed.option as echarts.EChartsOption, true);
      refreshHitPoints();
    } catch {
      // Ignore transient ZRender canvas errors during rapid unmount/resize
    }
  }, [computed, hasChartData, refreshHitPoints]);

  if (!hasChartData) {
    return (
      <div className="h-full flex items-center justify-center text-xs text-muted-foreground">
        {tx("暂无图表数据", "No chart data")}
      </div>
    );
  }

  return (
    <div
      className="h-full flex flex-col"
      data-testid={`widget-chart-${widget.id}`}
      data-hit-points={hitPointsJson}
    >
      {conformalInfo && (
        <div className="flex items-center justify-end gap-1.5 px-1 pb-1 shrink-0">
          <Badge
            variant="xblue"
            className="font-mono-tech"
            data-testid="chart-conformal-coverage-badge"
          >
            {conformalInfo.coverageRatio !== null
              ? tx(
                  `${conformalInfo.coverageSource === "nominal" ? "目标覆盖率" : "实测覆盖率"} ${(conformalInfo.coverageRatio * 100).toFixed(1)}%`,
                  `${conformalInfo.coverageSource === "nominal" ? "Target Coverage" : "Coverage"} ${(conformalInfo.coverageRatio * 100).toFixed(1)}%`
                )
              : tx("共形置信带", "Conformal Band")}
          </Badge>
        </div>
      )}
      <div ref={containerRef} className="flex-1 min-h-[140px] w-full" />
    </div>
  );
}
