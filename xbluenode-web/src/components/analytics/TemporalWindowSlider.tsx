import { useCallback, useMemo, useState } from "react";
import { Clock, Play, RotateCcw } from "lucide-react";
import { useI18n } from "@/i18n";
import { translateV7StudioGraphEnum } from "@/i18n/v7StudioGraph";
import {
  xblueApi,
  type AlgoRunResponse,
  type AlgoTopEntry,
} from "@/lib/api/xblue";
import { Badge, Button, Card, Select } from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface TemporalWindowSliderProps {
  subgraph?: string;
  compact?: boolean;
  onMotifResult?: (result: AlgoRunResponse) => void;
  onHighlightNodes?: (entries: AlgoTopEntry[]) => void;
  className?: string;
}

type RollingStepKey = "1h" | "6h" | "1d" | "7d";

const ROLLING_STEP_MS: Record<RollingStepKey, number> = {
  "1h": 3_600_000,
  "6h": 21_600_000,
  "1d": 86_400_000,
  "7d": 604_800_000,
};

const HORIZON_DAYS = 30;
const DAY_MS = 86_400_000;

function formatShortDate(ms: number): string {
  const dt = new Date(ms);
  const yyyy = dt.getFullYear();
  const mm = String(dt.getMonth() + 1).padStart(2, "0");
  const dd = String(dt.getDate()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd}`;
}

export function TemporalWindowSlider({
  subgraph,
  compact = false,
  onMotifResult,
  onHighlightNodes,
  className,
}: TemporalWindowSliderProps) {
  const { locale, tx, fmtNum } = useI18n();

  const horizonEndMs = useMemo(() => {
    const now = new Date();
    now.setHours(23, 59, 59, 0);
    return now.getTime();
  }, []);
  const horizonStartMs = horizonEndMs - HORIZON_DAYS * DAY_MS;

  const [startOffset, setStartOffset] = useState<number>(0);
  const [endOffset, setEndOffset] = useState<number>(HORIZON_DAYS);
  const [rollingStep, setRollingStep] = useState<RollingStepKey>("1d");
  const [running, setRunning] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [lastResult, setLastResult] = useState<AlgoRunResponse | null>(null);

  const windowStartMs = horizonStartMs + startOffset * DAY_MS;
  const windowEndMs = horizonStartMs + endOffset * DAY_MS;
  const windowStartIso = new Date(windowStartMs).toISOString();
  const windowEndIso = new Date(windowEndMs).toISOString();

  const runTemporalMotif = useCallback(
    async (
      nextStartOffset = startOffset,
      nextEndOffset = endOffset,
      nextRollingStep = rollingStep
    ) => {
      const sMs = horizonStartMs + nextStartOffset * DAY_MS;
      const eMs = Math.max(sMs + 3_600_000, horizonStartMs + nextEndOffset * DAY_MS);
      setRunning(true);
      setErrorMsg(null);
      try {
        const res = await xblueApi.runAlgorithm("TEMPORAL_MOTIF", {
          ...(subgraph && subgraph !== "main" ? { subgraph } : {}),
          params: {
            window_start: new Date(sMs).toISOString(),
            window_end: new Date(eMs).toISOString(),
            rolling_step: nextRollingStep,
            start: sMs,
            end: eMs,
            rolling: ROLLING_STEP_MS[nextRollingStep],
          },
        });
        const normalized: AlgoRunResponse = {
          algo: res.algo ?? "TEMPORAL_MOTIF",
          params_hash: res.params_hash ?? "",
          node_count: res.node_count ?? 0,
          edge_count: res.edge_count ?? 0,
          duration_ms: res.duration_ms ?? 0,
          backend: res.backend ?? "SIDECAR_SCIENCE",
          top: Array.isArray(res.top) ? res.top : [],
        };
        setLastResult(normalized);
        onMotifResult?.(normalized);
        onHighlightNodes?.(normalized.top);
      } catch (err) {
        setErrorMsg(
          err instanceof Error
            ? err.message
            : tx("时序模式分析失败", "Temporal motif query failed")
        );
      } finally {
        setRunning(false);
      }
    },
    [
      endOffset,
      horizonStartMs,
      onHighlightNodes,
      onMotifResult,
      rollingStep,
      startOffset,
      subgraph,
      tx,
    ]
  );

  const totalMotifHits = useMemo(() => {
    if (!lastResult) return 0;
    return lastResult.top.reduce(
      (sum, entry) =>
        sum + (typeof entry.score === "number" && Number.isFinite(entry.score) ? entry.score : 0),
      0
    );
  }, [lastResult]);

  const handleReset = () => {
    setStartOffset(0);
    setEndOffset(HORIZON_DAYS);
    setRollingStep("1d");
    setErrorMsg(null);
  };

  return (
    <Card
      className={cn(
        "shrink-0 border-border",
        compact ? "px-2.5 py-1.5" : "px-3 py-2",
        className
      )}
      data-testid="temporal-window-slider"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <span className="inline-flex items-center gap-1 font-semibold text-foreground shrink-0">
            <Clock className="h-3.5 w-3.5 text-xblue" />
            {tx("时间窗", "Time Window")}
          </span>

          <div className="flex items-center gap-1.5">
            <span className="font-mono-tech text-[11px] text-muted-foreground tabular-nums">
              {formatShortDate(windowStartMs)}
            </span>
            <input
              type="range"
              min={0}
              max={Math.max(0, endOffset - 1)}
              step={1}
              value={startOffset}
              onChange={(e) => {
                const next = Math.min(Number(e.target.value), endOffset - 1);
                setStartOffset(Math.max(0, next));
              }}
              aria-label={tx("起始时间", "Window Start")}
              data-testid="temporal-window-start-range"
              className="w-20 sm:w-24 accent-[#2563eb] cursor-pointer"
            />
            <span className="text-muted-foreground">–</span>
            <input
              type="range"
              min={Math.min(HORIZON_DAYS, startOffset + 1)}
              max={HORIZON_DAYS}
              step={1}
              value={endOffset}
              onChange={(e) => {
                const next = Math.max(Number(e.target.value), startOffset + 1);
                setEndOffset(Math.min(HORIZON_DAYS, next));
              }}
              aria-label={tx("截止时间", "Window End")}
              data-testid="temporal-window-end-range"
              className="w-20 sm:w-24 accent-[#2563eb] cursor-pointer"
            />
            <span className="font-mono-tech text-[11px] text-muted-foreground tabular-nums">
              {formatShortDate(windowEndMs)}
            </span>
          </div>

          <div className="flex items-center gap-1">
            <span className="text-[11px] text-muted-foreground">
              {tx("步长", "Step")}
            </span>
            <Select
              value={rollingStep}
              onChange={(e) =>
                setRollingStep(e.target.value as RollingStepKey)
              }
              className="h-7 w-24 text-[11px]"
              aria-label={tx("滚动步长", "Rolling Step")}
              data-testid="temporal-window-step-select"
            >
              <option value="1h">{tx("1 小时", "1 Hour")}</option>
              <option value="6h">{tx("6 小时", "6 Hours")}</option>
              <option value="1d">{tx("1 天", "1 Day")}</option>
              <option value="7d">{tx("7 天", "7 Days")}</option>
            </Select>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <div
            className="flex flex-wrap items-center gap-1.5"
            data-testid="temporal-motif-summary"
          >
            {lastResult ? (
              <>
                <Badge variant="xblue" className="font-mono-tech">
                  {tx("模式计数", "Motifs")} {fmtNum(totalMotifHits, 0)}
                </Badge>
                <Badge variant="outline" className="font-mono-tech">
                  {tx("节点", "Nodes")} {fmtNum(lastResult.node_count, 0)} ·{" "}
                  {tx("边", "Edges")} {fmtNum(lastResult.edge_count, 0)}
                </Badge>
                <Badge variant="neutral">
                  {translateV7StudioGraphEnum(
                    lastResult.backend ?? "SIDECAR_SCIENCE",
                    locale
                  )}
                </Badge>
              </>
            ) : (
              <span
                className="font-mono-tech text-[11px] text-muted-foreground"
                title={`${windowStartIso} ~ ${windowEndIso}`}
              >
                {tx(
                  `${endOffset - startOffset} 天窗口`,
                  `${endOffset - startOffset}d window`
                )}
              </span>
            )}
          </div>

          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={handleReset}
            aria-label={tx("重置时间窗", "Reset Window")}
          >
            <RotateCcw className="h-3 w-3" />
          </Button>
          <Button
            type="button"
            variant="primary"
            size="sm"
            disabled={running}
            onClick={() => void runTemporalMotif()}
            data-testid="temporal-window-apply"
          >
            <Play className="h-3 w-3" />
            {running ? tx("计算中…", "Running…") : tx("应用", "Apply")}
          </Button>
        </div>
      </div>

      {errorMsg && (
        <div
          data-testid="temporal-window-error"
          className="mt-1.5 rounded border border-red-500/35 bg-red-500/10 px-2 py-1 text-[11px] text-red-600 dark:text-red-400"
        >
          {errorMsg}
        </div>
      )}
    </Card>
  );
}
