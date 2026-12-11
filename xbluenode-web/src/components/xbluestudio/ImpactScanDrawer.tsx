import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, CheckCircle2, Radar, RefreshCw } from "lucide-react";
import { useI18n } from "@/i18n";
import { xblueApi, type SchemaImpactReport } from "@/lib/api/xblue";
import {
  Badge,
  Button,
  Card,
  Drawer,
  EmptyState,
} from "@/components/ui/primitives";

export interface ImpactScanDrawerProps {
  open: boolean;
  subgraphSlug: string;
  activeDraftId: string | null;
  onClose: () => void;
}

export function ImpactScanDrawer({
  open,
  subgraphSlug,
  activeDraftId,
  onClose,
}: ImpactScanDrawerProps) {
  const { tx, tEnum } = useI18n();
  const [report, setReport] = useState<SchemaImpactReport | null>(null);
  const [loading, setLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const runScan = useCallback(async () => {
    setLoading(true);
    setErrorMsg(null);
    try {
      const res = await xblueApi.scanSubgraphImpact(
        subgraphSlug,
        activeDraftId ? { draft_id: activeDraftId } : undefined
      );
      setReport(res);
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : tx("扫描失败", "Impact scan failed")
      );
    } finally {
      setLoading(false);
    }
  }, [activeDraftId, subgraphSlug, tx]);

  useEffect(() => {
    if (!open) return;
    void runScan();
  }, [open, runScan]);

  return (
    <Drawer
      open={open}
      onClose={onClose}
      widthClass="max-w-2xl"
      testId="impact-scan-drawer"
      closeTestId="close-impact-scan-btn"
      title={
        <div className="flex items-center gap-2">
          <Radar className="h-4 w-4 text-xblue shrink-0" />
          <span>{tx("下游影响检查", "Impact Scan")}</span>
          <Badge variant="outline" className="font-mono-tech">
            {subgraphSlug}
          </Badge>
          {report && (
            <Badge
              variant={report.has_breaking_impacts ? "danger" : "success"}
              data-testid="impact-breaking-badge"
            >
              {report.has_breaking_impacts
                ? tx("破坏性影响", "Breaking")
                : tx("兼容变更", "Compatible")}
            </Badge>
          )}
        </div>
      }
      footer={
        <>
          <Button
            type="button"
            variant="outline"
            data-testid="impact-rescan-btn"
            disabled={loading}
            onClick={() => void runScan()}
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
            {loading ? tx("扫描中…", "Scanning…") : tx("重新检查", "Rescan")}
          </Button>
          <Button type="button" onClick={onClose}>
            {tx("关闭", "Close")}
          </Button>
        </>
      }
    >
      {errorMsg && (
        <div
          data-testid="impact-scan-error"
          className="rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
        >
          {errorMsg}
        </div>
      )}

      {loading && !report ? (
        <Card className="p-8 text-center text-xs text-muted-foreground">
          {tx("扫描下游引用中…", "Scanning downstream references…")}
        </Card>
      ) : report ? (
        <div className="space-y-4">
          <Card className="p-3 space-y-2" data-testid="impact-removed-symbols">
            <div className="flex items-center justify-between">
              <span className="font-semibold">
                {tx("拟移除符号", "Removed Symbols")}
              </span>
              <Badge variant="neutral" className="font-mono-tech">
                {report.removed_symbols.length}
              </Badge>
            </div>
            {report.removed_symbols.length === 0 ? (
              <div className="flex items-center gap-1.5 text-muted-foreground">
                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-600" />
                <span>{tx("无删减模型符号", "No removed symbols")}</span>
              </div>
            ) : (
              <div className="flex flex-wrap gap-1.5">
                {report.removed_symbols.map((sym) => (
                  <Badge
                    key={sym}
                    variant="warning"
                    className="font-mono-tech"
                  >
                    {sym}
                  </Badge>
                ))}
              </div>
            )}
          </Card>

          <Card className="overflow-hidden" data-testid="impact-assets-card">
            <div className="flex items-center justify-between border-b border-border bg-muted/30 px-3 py-2">
              <span className="font-semibold flex items-center gap-1.5">
                {report.has_breaking_impacts && (
                  <AlertTriangle className="h-3.5 w-3.5 text-red-500" />
                )}
                {tx("受影响消费资产", "Impacted Assets")}
              </span>
              <Badge variant="outline" className="font-mono-tech">
                {report.impacted_assets.length}
              </Badge>
            </div>

            {report.impacted_assets.length === 0 ? (
              <EmptyState
                title={tx("下游指标、查询、流程、看板与智能体均无受损引用", "Zero downstream broken references")}
                className="py-8"
              />
            ) : (
              <div className="overflow-x-auto">
                <table
                  className="w-full text-xs border-collapse"
                  data-testid="impact-assets-table"
                >
                  <thead>
                    <tr className="border-b border-border bg-muted/20 text-left text-muted-foreground">
                      <th className="px-3 py-2 font-medium">
                        {tx("类别", "Kind")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {tx("资产名称", "Asset")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {tx("失效符号", "Broken Symbol")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {tx("诊断说明", "Reason")}
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border">
                    {report.impacted_assets.map((item, idx) => (
                      <tr
                        key={`${item.asset_id}-${item.broken_symbol}-${idx}`}
                        data-testid={`impact-asset-row-${idx}`}
                        className="hover:bg-hover-bg"
                      >
                        <td className="px-3 py-2 whitespace-nowrap">
                          <Badge variant="outline">
                            {tEnum(item.asset_kind)}
                          </Badge>
                        </td>
                        <td className="px-3 py-2 font-medium">
                          <div>{item.asset_name}</div>
                          <div className="font-mono-tech text-[10px] text-muted-foreground">
                            {item.asset_id}
                          </div>
                        </td>
                        <td className="px-3 py-2 font-mono-tech text-red-600 dark:text-red-400">
                          {item.broken_symbol}
                        </td>
                        <td className="px-3 py-2 text-muted-foreground">
                          {item.reason}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Card>
        </div>
      ) : null}
    </Drawer>
  );
}
