import { useMemo } from "react";
import { useI18n } from "@/i18n";
import { useTheme } from "@/lib/theme";
import type { AlgoTopEntry } from "@/lib/api/xblue";
import type { AlgoVisualMode } from "@/components/xbluegraph/AlgoPanel";
import { cn } from "@/lib/utils";
import {
  buildTypeColorMap,
  DARK_TYPE_PALETTE,
  LIGHT_TYPE_PALETTE,
  translateNodeTypeLabel,
  type GraphColorMode,
} from "./SigmaCanvas";

export interface AlgoLegendProps {
  colorMode: GraphColorMode;
  colorMetricKey: string;
  distinctTypes: string[];
  algoMode: AlgoVisualMode;
  algoEntries: AlgoTopEntry[];
  activeTypeFilter?: string;
  onToggleTypeFilter?: (typeName: string) => void;
  isDark?: boolean;
}

export function AlgoLegend({
  colorMode,
  colorMetricKey,
  distinctTypes,
  algoMode,
  algoEntries,
  activeTypeFilter = "",
  onToggleTypeFilter,
  isDark: isDarkProp,
}: AlgoLegendProps) {
  const { isZh, tx } = useI18n();
  const { isDark: themeDark } = useTheme();
  const isDark = isDarkProp ?? themeDark;
  const palette = isDark ? DARK_TYPE_PALETTE : LIGHT_TYPE_PALETTE;
  const typeColorMap = useMemo(
    () => buildTypeColorMap(distinctTypes, isDark),
    [distinctTypes, isDark]
  );

  if (colorMode === "METRIC") {
    return (
      <div
        className="flex shrink-0 flex-wrap items-center gap-3 px-3 py-1.5 border-t border-border bg-card/80 text-[11px] text-muted-foreground"
        data-testid="algo-legend"
      >
        <span className="font-medium text-foreground">
          {tx("指标热度", "Metric Heat")} ({colorMetricKey || "—"}):
        </span>
        <span className="inline-flex items-center gap-1">
          <span className="h-2.5 w-2.5 rounded-full bg-[#71717a]" />
          {tx("低值", "Low")}
        </span>
        <span className="inline-flex items-center gap-1">
          <span className="h-2.5 w-2.5 rounded-full bg-[#06b6d4]" />
          {tx("中值", "Medium")}
        </span>
        <span className="inline-flex items-center gap-1">
          <span
            className="h-2.5 w-2.5 rounded-full"
            style={{ backgroundColor: isDark ? "#3b82f6" : "#2563eb" }}
          />
          {tx("高值", "High")}
        </span>
      </div>
    );
  }

  if (colorMode === "ALGO" || algoMode !== "NONE") {
    const communities = Array.from(
      new Set(
        algoEntries
          .map((e) => e.community)
          .filter((c): c is number => c !== null && c !== undefined)
      )
    ).slice(0, 8);

    return (
      <div
        className="flex shrink-0 flex-wrap items-center gap-3 px-3 py-1.5 border-t border-border bg-card/80 text-[11px] text-muted-foreground"
        data-testid="algo-legend"
      >
        <span className="font-medium text-foreground">
          {tx("算法映射", "Algorithm Mapping")}:
        </span>
        {communities.length > 0 ? (
          communities.map((c) => (
            <span
              key={c}
              className="inline-flex items-center gap-1 font-mono-tech"
            >
              <span
                className="h-2.5 w-2.5 rounded-full"
                style={{
                  backgroundColor: palette[Math.abs(c) % palette.length],
                }}
              />
              {tx(`社团 ${c}`, `C-${c}`)}
            </span>
          ))
        ) : (
          <span>
            {tx(
              "节点尺寸按中心性得分缩放",
              "Node size scaled by centrality score"
            )}
          </span>
        )}
      </div>
    );
  }

  return (
    <div
      className="flex shrink-0 flex-nowrap items-center gap-2 overflow-x-auto px-3 py-1.5 border-t border-border bg-card/80 text-[11px] text-muted-foreground"
      data-testid="algo-legend"
    >
      <span className="font-medium text-foreground shrink-0 whitespace-nowrap">
        {tx("图例", "Legend")}:
      </span>
      {distinctTypes.length === 0 ? (
        <span className="shrink-0">{tx("暂无类型", "No types")}</span>
      ) : (
        distinctTypes.map((t) => {
          const color = typeColorMap.get(t) ?? palette[0];
          const selected = activeTypeFilter === t;
          const faded = Boolean(activeTypeFilter) && !selected;
          if (onToggleTypeFilter) {
            return (
              <button
                key={t}
                type="button"
                onClick={() => onToggleTypeFilter(t)}
                className={cn(
                  "inline-flex shrink-0 whitespace-nowrap items-center gap-1.5 rounded-md px-2 py-0.5 transition-colors cursor-pointer",
                  selected
                    ? "bg-xblue-soft text-xblue font-medium border border-xblue/45 hover:bg-xblue-soft-hover"
                    : faded
                      ? "opacity-45 hover:opacity-100 hover:bg-hover-bg text-foreground/80"
                      : "hover:bg-hover-bg hover:text-foreground text-foreground/90"
                )}
              >
                <span
                  className="h-2.5 w-2.5 rounded-full shrink-0"
                  style={{ backgroundColor: color }}
                />
                <span>{translateNodeTypeLabel(t, isZh)}</span>
              </button>
            );
          }
          return (
            <span
              key={t}
              className="inline-flex shrink-0 whitespace-nowrap items-center gap-1.5 text-foreground/90"
            >
              <span
                className="h-2.5 w-2.5 rounded-full shrink-0"
                style={{ backgroundColor: color }}
              />
              <span>{translateNodeTypeLabel(t, isZh)}</span>
            </span>
          );
        })
      )}
    </div>
  );
}
