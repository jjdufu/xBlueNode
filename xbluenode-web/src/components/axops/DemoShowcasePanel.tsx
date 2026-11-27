import { useCallback, useEffect, useState } from "react";
import { Link } from "react-router";
import {
  AlertTriangle,
  ExternalLink,
  Play,
  RefreshCw,
  Rocket,
  Sparkles,
} from "lucide-react";
import {
  axopsApi,
  type DemoLoadResponse,
  type DemoScenario,
  type ShowcaseLoadResponse,
  type SystemInfoResponse,
} from "@/lib/api/axops";
import { ApiError } from "@/lib/api/client";
import { xblueviewApi } from "@/lib/api/xblueview";
import { Badge, Button, Card } from "@/components/ui/primitives";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { DEMO_SCENARIO_SPECS } from "./constants";

export interface DemoShowcasePanelProps {
  systemInfo: SystemInfoResponse | null;
}

export function DemoShowcasePanel({ systemInfo }: DemoShowcasePanelProps) {
  const { isZh, tx, fmtNum } = useI18n();

  const [existingDashboardSlugs, setExistingDashboardSlugs] = useState<
    Set<string>
  >(new Set());
  const [loadingDashboards, setLoadingDashboards] = useState(false);

  const [loadingShowcase, setLoadingShowcase] = useState(false);
  const [showcaseResult, setShowcaseResult] =
    useState<ShowcaseLoadResponse | null>(null);

  const [loadingScenario, setLoadingScenario] = useState<DemoScenario | null>(
    null
  );
  const [demoResults, setDemoResults] = useState<
    Partial<Record<DemoScenario, DemoLoadResponse>>
  >({});

  const [noticeMsg, setNoticeMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const loadDashboards = useCallback(async () => {
    setLoadingDashboards(true);
    try {
      const dashRes = await xblueviewApi.listDashboards({ limit: 100 });
      const slugs = new Set<string>();
      for (const d of dashRes?.items ?? []) {
        if (d.slug) slugs.add(d.slug);
      }
      setExistingDashboardSlugs(slugs);
    } catch {
      // Keep existing state if dashboard list fetch fails transiently
    } finally {
      setLoadingDashboards(false);
    }
  }, []);

  useEffect(() => {
    void loadDashboards();
  }, [loadDashboards]);

  const handleLoadShowcase = async () => {
    setLoadingShowcase(true);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      try {
        const res = await axopsApi.loadShowcase();
        setShowcaseResult(res);
        const subgraphCount = res.loaded_subgraphs?.length ?? 0;
        setNoticeMsg(
          tx(
            `多行业样例装载完成：${subgraphCount} 个子图、${fmtNum(res.node_count, 0)} 节点、${fmtNum(res.lake_total_rows, 0)} 湖表行`,
            `Showcase loaded: ${subgraphCount} subgraphs, ${fmtNum(res.node_count, 0)} nodes, ${fmtNum(res.lake_total_rows, 0)} lake rows`
          )
        );
      } catch (err) {
        if (err instanceof ApiError && err.status === 404) {
          const fallback = await axopsApi.loadDemoScenario("supply_chain");
          setDemoResults((prev) => ({ ...prev, supply_chain: fallback }));
          setNoticeMsg(
            tx(
              `演示场景 supply_chain 装载完成：写入 ${fmtNum(fallback.metric_points_written, 0)} 条时序点`,
              `Demo scenario supply_chain loaded: ${fmtNum(fallback.metric_points_written, 0)} metric points written`
            )
          );
        } else {
          throw err;
        }
      }
      await loadDashboards();
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("装载全景样例失败", "Failed to load showcase data")
      );
    } finally {
      setLoadingShowcase(false);
    }
  };

  const handleLoadDemo = async (scenario: DemoScenario) => {
    setLoadingScenario(scenario);
    setErrorMsg(null);
    setNoticeMsg(null);
    try {
      const res = await axopsApi.loadDemoScenario(scenario);
      setDemoResults((prev) => ({ ...prev, [scenario]: res }));
      if (res.dashboard_slug) {
        setExistingDashboardSlugs((prev) => {
          const next = new Set(prev);
          next.add(res.dashboard_slug);
          return next;
        });
      }
      setNoticeMsg(
        tx(
          `演示场景 ${scenario} 装载完成：写入 ${fmtNum(res.metric_points_written, 0)} 条时序点`,
          `Demo scenario ${scenario} loaded: ${fmtNum(res.metric_points_written, 0)} metric points written`
        )
      );
      await loadDashboards();
    } catch (err) {
      setErrorMsg(
        err instanceof Error
          ? err.message
          : tx("装载演示场景失败", "Failed to load demo scenario")
      );
    } finally {
      setLoadingScenario(null);
    }
  };

  const envLabel = (systemInfo?.env || "development").toUpperCase();

  return (
    <div className="space-y-5" data-testid="ops-demo-panel">
      {/* Scope & Environment Guard Banner */}
      <Card className="p-3.5 border-amber-500/35 bg-amber-500/5 flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex items-start gap-2 min-w-0">
          <AlertTriangle className="h-4 w-4 text-amber-600 dark:text-amber-400 shrink-0 mt-0.5" />
          <div className="space-y-0.5 min-w-0">
            <div className="font-semibold text-foreground">
              {tx("演示与样例数据管理工具", "Demo & Showcase Data Utilities")}
            </div>
            <p className="text-[11px] text-muted-foreground leading-relaxed">
              {tx(
                "仅用于评估与演示环境向当前租户填充样例数据；生产环境默认关闭，亦可通过环境开关一键隐藏并禁用接口。",
                "Intended for evaluation and demo tenants only. Disabled by default in production and removable via environment switch."
              )}
            </p>
          </div>
        </div>
        <div className="flex items-center gap-1.5 shrink-0">
          <Badge variant="outline" className="font-mono-tech">
            {envLabel}
          </Badge>
          <Badge variant="neutral">
            {tx("可按需关闭", "Removable Module")}
          </Badge>
        </div>
      </Card>

      {errorMsg && (
        <div
          role="alert"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3.5 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {noticeMsg && (
        <div
          data-testid="ops-demo-notice"
          className="rounded-md border border-xblue/35 bg-xblue-soft px-3.5 py-2 text-xs text-xblue"
        >
          {noticeMsg}
        </div>
      )}

      {/* 1. Multi-Industry Showcase Vector Seeder */}
      <Card className="p-4 space-y-3" data-testid="ops-showcase-section">
        <div className="flex flex-wrap items-start justify-between gap-3 border-b border-border pb-3">
          <div className="space-y-1 min-w-0">
            <div className="text-sm font-semibold flex items-center gap-2">
              <Sparkles className="h-4 w-4 text-xblue shrink-0" />
              <span>{tx("多行业全景样例装载", "Multi-Industry Showcase Loader")}</span>
              <Badge variant="xblue">{tx("四行业组合", "4 Worlds")}</Badge>
            </div>
            <p className="text-xs text-muted-foreground leading-relaxed">
              {tx(
                "幂等灌入电力配网、集团风控、半导体供应链与城市急诊四套模型子图、湖表数据、时序指标与发布看板。",
                "Idempotently seeds power grid, financial risk, semiconductor supply, and medical dispatch subgraphs, lake tables, telemetry, and cockpits."
              )}
            </p>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <Button
              type="button"
              variant="primary"
              size="sm"
              data-testid="ops-load-showcase-btn"
              disabled={loadingShowcase || loadingScenario !== null}
              onClick={() => void handleLoadShowcase()}
            >
              <Sparkles
                className={cn("h-3.5 w-3.5", loadingShowcase && "animate-pulse")}
              />
              {loadingShowcase
                ? tx("装载中…", "Loading…")
                : tx("装载样例", "Load Showcase")}
            </Button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
          <Badge variant="neutral">power_grid</Badge>
          <Badge variant="neutral">fin_risk</Badge>
          <Badge variant="neutral">semi_supply</Badge>
          <Badge variant="neutral">med_dispatch</Badge>
        </div>

        {showcaseResult && (
          <div
            data-testid="ops-showcase-result"
            className="rounded-md border border-xblue/35 bg-xblue-soft/45 p-3 flex flex-wrap items-center justify-between gap-3 text-xs"
          >
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono-tech tabular-nums text-foreground">
              <span>
                {tx("节点", "Nodes")}: {fmtNum(showcaseResult.node_count, 0)}
              </span>
              <span>
                {tx("关系边", "Links")}: {fmtNum(showcaseResult.link_count, 0)}
              </span>
              <span>
                {tx("湖表行", "Lake Rows")}:{" "}
                {fmtNum(showcaseResult.lake_total_rows, 0)}
              </span>
              <span>
                {tx("24h 时序", "24h Telemetry")}:{" "}
                {fmtNum(showcaseResult.metric_points_24h, 0)}
              </span>
              <span className="text-muted-foreground">
                {fmtNum(showcaseResult.elapsed_ms, 0)} ms
              </span>
            </div>
            <Link
              to="/"
              className="inline-flex items-center gap-1 font-medium text-xblue hover:underline"
            >
              {tx("查看总控看板", "Open Dashboard")}
              <ExternalLink className="h-3 w-3" />
            </Link>
          </div>
        )}
      </Card>

      {/* 2. Single-Industry Full-Stack Demo Scenarios */}
      <Card className="p-4 space-y-3" data-testid="demo-scenarios-section">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2.5">
          <div className="space-y-0.5">
            <div className="text-sm font-semibold flex items-center gap-2">
              <Rocket className="h-4 w-4 text-xblue" />
              {tx("单行业全栈演示场景", "Single-Industry Demo Scenarios")}
            </div>
            <p className="text-xs text-muted-foreground">
              {tx(
                "安装指定行业模板包、写入 30 日模拟时序回放并生成推演沙盘与驾驶舱。",
                "Installs a template pack, replays 30-day synthetic telemetry, and provisions simulation scenarios and dashboards."
              )}
            </p>
          </div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={loadingDashboards}
            onClick={() => void loadDashboards()}
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", loadingDashboards && "animate-spin")}
            />
            {tx("刷新", "Refresh")}
          </Button>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          {DEMO_SCENARIO_SPECS.map((spec) => {
            const loaded = demoResults[spec.scenario];
            const isRunning = loadingScenario === spec.scenario;
            const targetSlug =
              loaded?.dashboard_slug ?? spec.defaultDashboardSlug;
            const isDashboardReady =
              Boolean(loaded?.dashboard_slug) ||
              existingDashboardSlugs.has(targetSlug);

            return (
              <Card
                key={spec.scenario}
                data-testid={`demo-card-${spec.scenario}`}
                className="p-3.5 flex flex-col justify-between gap-3 bg-muted/15"
              >
                <div className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-foreground">
                      {isZh ? spec.title : spec.enTitle}
                    </span>
                    <Badge variant="outline">
                      {isZh ? spec.industry : spec.enIndustry}
                    </Badge>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {spec.nodeTypes.map((nt) => (
                      <Badge key={nt} variant="neutral" className="text-[10px]">
                        {nt}
                      </Badge>
                    ))}
                  </div>
                  <p className="text-[11px] text-muted-foreground leading-relaxed">
                    {isZh ? spec.highlights : spec.enHighlights}
                  </p>
                </div>

                <div className="space-y-2 pt-2 border-t border-border/70">
                  {loaded && (
                    <div
                      data-testid={`demo-loaded-summary-${spec.scenario}`}
                      className="rounded border border-xblue/35 bg-xblue-soft/60 p-2 text-[11px] space-y-1"
                    >
                      <div className="font-mono-tech text-xblue font-medium">
                        {tx(
                          `时序写入: ${fmtNum(loaded.metric_points_written, 0)} 点`,
                          `Telemetry: ${fmtNum(loaded.metric_points_written, 0)} pts`
                        )}
                      </div>
                      <Link
                        to={`/view/${encodeURIComponent(loaded.dashboard_slug)}`}
                        data-testid={`demo-dashboard-link-${spec.scenario}`}
                        className="inline-flex items-center gap-1 font-medium text-xblue underline"
                      >
                        {tx("打开驾驶舱", "Open Dashboard")} (/view/
                        {loaded.dashboard_slug})
                        <ExternalLink className="h-3 w-3" />
                      </Link>
                    </div>
                  )}

                  <div className="flex items-center justify-between gap-2">
                    {isDashboardReady ? (
                      <Link
                        to={`/view/${encodeURIComponent(targetSlug)}`}
                        className="text-[11px] font-mono-tech text-xblue hover:underline inline-flex items-center gap-1"
                      >
                        /view/{targetSlug}
                        <ExternalLink className="h-2.5 w-2.5" />
                      </Link>
                    ) : (
                      <Badge
                        variant="outline"
                        data-testid={`demo-dashboard-unavailable-${spec.scenario}`}
                      >
                        {tx("装载后可用", "Install to enable")}
                      </Badge>
                    )}

                    <Button
                      type="button"
                      variant="primary"
                      size="sm"
                      data-testid={`load-demo-btn-${spec.scenario}`}
                      disabled={loadingShowcase || loadingScenario !== null}
                      onClick={() => void handleLoadDemo(spec.scenario)}
                    >
                      <Play className="h-3 w-3" />
                      {isRunning
                        ? tx("装载中…", "Loading…")
                        : tx("装载演示", "Load Demo")}
                    </Button>
                  </div>
                </div>
              </Card>
            );
          })}
        </div>
      </Card>
    </div>
  );
}
