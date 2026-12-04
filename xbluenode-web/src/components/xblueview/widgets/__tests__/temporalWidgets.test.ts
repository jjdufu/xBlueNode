import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { enhanceClientEChartsOption } from "../../../../lib/chartTheme.ts";
import {
  buildEChartsOption,
  containsFunctionValue,
  extractReplaySummaryMetrics,
  filterWidgetsByViewTab,
  normalizeRowInspectorSpec,
  parseAttributionBreakdown,
  queryResultToWidgetData,
} from "../../logic.ts";

describe("Step 39 temporal widgets & attribution contracts", () => {
  it("RANGE_CANDLESTICK builds dual synchronized grids, MA overlays, markers, and pure SSR JSON", () => {
    const sampleData = {
      columns: [
        { name: "step_key", data_type: "STRING" },
        { name: "open", data_type: "FLOAT64" },
        { name: "high", data_type: "FLOAT64" },
        { name: "low", data_type: "FLOAT64" },
        { name: "close", data_type: "FLOAT64" },
        { name: "volume", data_type: "FLOAT64" },
        { name: "signal_flag", data_type: "BOOLEAN" },
      ],
      rows: [
        ["2026-03-01", 100.0, 108.5, 98.2, 106.0, 1200, false],
        ["2026-03-02", 106.0, 107.0, 101.0, 102.5, 980, true],
        ["2026-03-03", 102.5, 112.0, 102.0, 110.5, 1650, false],
        ["2026-03-04", 110.5, 114.0, 109.0, 113.0, 1410, false],
        ["2026-03-05", 113.0, 115.0, 108.0, 109.5, 1120, false],
      ],
    };

    const lightRes = buildEChartsOption({
      kind: "RANGE_CANDLESTICK",
      title: "传感器包络带",
      data: sampleData,
      isDark: false,
      locale: "zh-CN",
      options: {
        ma_periods: [3, 5],
        markers: [{ x: "2026-03-04", label: "巡检点" }, { y: 110, kind: "line", label: "上限" }],
      },
    });

    assert.equal(lightRes.clickField, "step_key");
    assert.equal(containsFunctionValue(lightRes.option), false);

    const grids = lightRes.option.grid as Array<Record<string, unknown>>;
    assert.equal(Array.isArray(grids), true);
    assert.equal(grids.length, 2);

    const axisPointer = lightRes.option.axisPointer as Record<string, unknown>;
    assert.deepEqual(axisPointer.link, [{ xAxisIndex: [0, 1] }]);

    const series = lightRes.option.series as Array<Record<string, unknown>>;
    // 1 candlestick + 2 MA overlays + 1 lower activity bar = 4 series
    assert.equal(series.length, 4);
    const candle = series[0]!;
    assert.equal(candle.type, "candlestick");
    const candleData = candle.data as number[][];
    // [open, close, low, high]
    assert.deepEqual(candleData[0], [100.0, 106.0, 98.2, 108.5]);
    assert.deepEqual(candleData[1], [106.0, 102.5, 101.0, 107.0]);

    const itemStyle = candle.itemStyle as Record<string, string>;
    assert.equal(itemStyle.color, "#0d9488");
    assert.equal(itemStyle.color0, "#d97706");

    const markPoint = candle.markPoint as { data: unknown[] };
    assert.equal(markPoint.data.length, 2);
    const markLine = candle.markLine as { data: unknown[] };
    assert.equal(markLine.data.length, 1);

    const darkRes = buildEChartsOption({
      kind: "RANGE_CANDLESTICK",
      data: sampleData,
      isDark: true,
      locale: "en-US",
    });
    const darkCandle = (darkRes.option.series as Array<Record<string, unknown>>)[0]!;
    const darkStyle = darkCandle.itemStyle as Record<string, string>;
    assert.equal(darkStyle.color, "#2dd4bf");
    assert.equal(darkStyle.color0, "#fb923c");

    const enhanced = enhanceClientEChartsOption(darkRes.option, {
      isDark: true,
      locale: "en",
      chartKind: "RANGE_CANDLESTICK",
    });
    const enhancedCandle = (enhanced.series as Array<Record<string, unknown>>)[0]!;
    assert.deepEqual(enhancedCandle.itemStyle, darkStyle);
  });

  it("TRAJECTORY_DRAWDOWN builds primary + up to 3 benchmarks, halt bands, and underwater drawdown trough", () => {
    const trajData = {
      columns: [
        { name: "step_key", data_type: "STRING" },
        { name: "nav_multiple", data_type: "FLOAT64" },
        { name: "bench_1", data_type: "FLOAT64" },
        { name: "bench_2", data_type: "FLOAT64" },
        { name: "is_halted", data_type: "BOOLEAN" },
      ],
      rows: [
        ["2026-01-01", 1.0, 1.0, 1.0, false],
        ["2026-01-02", 1.08, 1.03, 1.01, false],
        ["2026-01-03", 1.02, 0.99, 0.98, true],
        ["2026-01-04", 0.972, 0.96, 0.97, true],
        ["2026-01-05", 1.12, 1.04, 1.02, false],
      ],
    };

    const built = buildEChartsOption({
      kind: "TRAJECTORY_DRAWDOWN",
      data: trajData,
      isDark: false,
      locale: "zh-CN",
    });

    assert.equal(containsFunctionValue(built.option), false);
    const series = built.option.series as Array<Record<string, unknown>>;
    // primary + 2 benchmarks + 1 drawdown = 4
    assert.equal(series.length, 4);

    const primary = series[0]!;
    const markArea = primary.markArea as { data: unknown[] };
    assert.equal(markArea.data.length, 1);

    const ddSeries = series[3]!;
    assert.equal(ddSeries.xAxisIndex, 1);
    assert.equal(ddSeries.yAxisIndex, 1);
    const ddData = ddSeries.data as number[];
    assert.equal(ddData.every((v) => v <= 0), true);
    // Trough at index 3: (0.972 - 1.08) / 1.08 = -0.1
    assert.equal(Math.abs((ddData[3] ?? 0) - -0.1) < 1e-5, true);
    const ddMarkPoint = ddSeries.markPoint as { data: Array<{ coord: unknown[] }> };
    assert.equal(ddMarkPoint.data.length, 1);
    assert.deepEqual(ddMarkPoint.data[0]?.coord, ["2026-01-04", -0.1]);

    const enhanced = enhanceClientEChartsOption(built.option, {
      isDark: false,
      locale: "en",
      chartKind: "TRAJECTORY_DRAWDOWN",
      decimals: 2,
    });
    const enhancedDd = (enhanced.series as Array<Record<string, unknown>>)[3]!;
    assert.equal(
      (enhancedDd.areaStyle as Record<string, unknown>).origin,
      "end"
    );
    const formatter = (enhanced.tooltip as { formatter: (p: unknown) => string })
      .formatter;
    const html = formatter([
      {
        axisValueLabel: "2026-01-05",
        seriesName: "Trajectory",
        seriesType: "line",
        axisIndex: 0,
        value: 1.12,
        color: "#2563eb",
      },
      {
        axisValueLabel: "2026-01-05",
        seriesName: "bench_1",
        seriesType: "line",
        axisIndex: 0,
        value: 1.04,
        color: "#0d9488",
      },
    ]);
    assert.equal(html.includes("Δ +0.08"), true);
  });

  it("parseAttributionBreakdown verifies exact formula identity and renders MUTED / null items as 0.0", () => {
    const spec = normalizeRowInspectorSpec({
      row_inspector: {
        enabled: true,
        entity_key_column: "unit_code",
        title_column: "unit_name",
        score_column: "composite_score",
        attribution_column: "attribution_json",
        detail_series_sql:
          "SELECT step_key, open, high, low, close FROM unit_bars WHERE unit_code = :entity_key",
        quick_actions: [
          {
            label_zh: "记入台账",
            label_en: "Log Entry",
            subgraph_slug: "grid_ops",
            node_type: "DispatchUnit",
            action_name: "log_ledger",
          },
        ],
      },
    });
    assert.notEqual(spec, null);
    assert.equal(spec!.entityKeyColumn, "unit_code");
    assert.equal(spec!.quickActions.length, 1);

    const rowObj: Record<string, unknown> = {
      unit_code: "UNIT-101",
      unit_name: "北郊主变单元",
      composite_score: 126,
      attribution_json: JSON.stringify({
        baseline: 100,
        min_score: 0,
        max_score: 200,
        total_score: 126,
        groups: [
          {
            group_key: "efficiency",
            title_zh: "效率增益",
            title_en: "Efficiency",
            items: [
              {
                key: "load_balance",
                label_zh: "负载均衡度",
                label_en: "Load Balance",
                raw_value: "94.2%",
                points: 22,
                status: "ACTIVE",
              },
              {
                key: "thermal_margin",
                label_zh: "温升裕度",
                label_en: "Thermal Margin",
                raw_value: "18.5C",
                points: 12,
                status: "ACTIVE",
              },
              {
                key: "offline_probe",
                label_zh: "备用探头",
                label_en: "Backup Probe",
                raw_value: null,
                points: 15,
                status: "MUTED",
              },
            ],
          },
          {
            group_key: "penalty",
            title_zh: "风险扣减",
            title_en: "Penalties",
            items: [
              {
                key: "harmonic_drift",
                label_zh: "谐波偏移",
                label_en: "Harmonic Drift",
                raw_value: "3.1%",
                points: -8,
                status: "ACTIVE",
              },
              {
                key: "null_sensor",
                label_zh: "辅助通道",
                label_en: "Aux Channel",
                raw_value: null,
                points: -5,
              },
            ],
          },
        ],
        shap_top_features: [
          {
            feature: "f_load",
            label_zh: "负载率特征",
            label_en: "Load Ratio",
            contribution: 0.215,
          },
        ],
        risk_badges: ["运行平稳"],
      }),
    };

    const parsed = parseAttributionBreakdown(
      rowObj.attribution_json,
      rowObj,
      spec!
    );

    assert.equal(parsed.baseline, 100);
    assert.equal(parsed.positiveDelta, 34);
    assert.equal(parsed.negativeDelta, -8);
    assert.equal(parsed.computedTotal, 126);
    assert.equal(parsed.totalScore, 126);
    assert.equal(parsed.identityVerified, true);
    assert.equal(parsed.formulaText, "clip(100 + 34 - 8, 0, 200) = 126");

    const mutedLeft = parsed.leftGroup.items.find(
      (i) => i.key === "offline_probe"
    );
    assert.equal(mutedLeft?.isMuted, true);
    assert.equal(mutedLeft?.effectivePoints, 0);
    assert.equal(mutedLeft?.rawDisplay, "-");

    const mutedRight = parsed.rightGroup.items.find(
      (i) => i.key === "null_sensor"
    );
    assert.equal(mutedRight?.isMuted, true);
    assert.equal(mutedRight?.effectivePoints, 0);
    assert.equal(parsed.leftGroup.subtotal, 34);
    assert.equal(parsed.rightGroup.subtotal, -8);
    assert.equal(parsed.shapFeatures.length, 1);
  });

  it("filterWidgetsByViewTab, queryResultToWidgetData, and extractReplaySummaryMetrics work deterministically", () => {
    const widgets = [
      { id: "w-1", title: "总览指标" },
      { id: "w-2", title: "区间包络" },
      { id: "w-3", title: "轨迹回撤" },
    ];
    const tabs = [
      {
        key: "overview",
        label_zh: "总览",
        label_en: "Overview",
        widget_ids: ["w-1", "w-2"],
      },
      {
        key: "replay",
        label_zh: "回放",
        label_en: "Replay",
        widget_ids: ["w-3"],
      },
    ];
    assert.deepEqual(
      filterWidgetsByViewTab(widgets, tabs, "replay").map((w) => w.id),
      ["w-3"]
    );

    const widgetData = queryResultToWidgetData({
      columns: [
        { name: "step_key", data_type: "STRING" },
        { name: "close", data_type: "FLOAT64" },
      ],
      rows: [{ step_key: "2026-03-01", close: 105.5 }],
      row_count: 1,
      truncated: false,
    });
    assert.deepEqual(widgetData.rows, [["2026-03-01", 105.5]]);

    const cohortMetrics = extractReplaySummaryMetrics({
      summary_json: {
        primary: {
          terminal_multiple: 1.42,
          max_drawdown: 0.085,
          retention_rate: 0.36,
        },
        cohort: {
          origin_count: 48,
          terminal_multiple_mean: 1.38,
          terminal_multiple_p10: 1.12,
          terminal_multiple_p50: 1.36,
          terminal_multiple_p90: 1.68,
          max_drawdown_p50: 0.092,
          positive_excess_win_rate: { bench_a: 0.75 },
        },
      },
    });
    assert.equal(cohortMetrics.terminalMultiple, 1.42);
    assert.equal(cohortMetrics.medianMultiple, 1.36);
    assert.equal(cohortMetrics.p10Multiple, 1.12);
    assert.equal(cohortMetrics.p90Multiple, 1.68);
    assert.equal(cohortMetrics.positiveOriginRatio, 0.75);
    assert.equal(cohortMetrics.originCount, 48);
  });
});
