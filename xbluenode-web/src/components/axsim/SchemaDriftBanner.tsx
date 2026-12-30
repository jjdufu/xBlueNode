import { AlertTriangle, RefreshCw } from "lucide-react";
import type { AxSandboxRecord } from "@/lib/api/axsim";
import { Badge, Button } from "@/components/ui/primitives";
import { useI18n } from "@/i18n";

export interface SchemaDriftBannerProps {
  readonly sandbox: AxSandboxRecord;
  readonly canRefresh?: boolean;
  readonly refreshing?: boolean;
  readonly onRefreshBase?: () => void;
}

export function SchemaDriftBanner({
  sandbox,
  canRefresh = false,
  refreshing = false,
  onRefreshBase,
}: SchemaDriftBannerProps) {
  const { tx } = useI18n();

  if (!sandbox.schema_drifted) {
    return null;
  }

  return (
    <div
      data-testid="schema-drift-banner"
      className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-amber-500/45 bg-amber-500/10 px-3.5 py-2.5 text-xs"
    >
      <div className="flex flex-wrap items-center gap-2 text-amber-800 dark:text-amber-300">
        <AlertTriangle className="h-4 w-4 shrink-0" />
        <span className="font-semibold">
          {tx("模型结构漂移", "Schema Drift")}
        </span>
        <span>
          {tx(
            "沙盘基线与当前已发布模型版本不一致，回写生产需开启漂移确认或同步基线。",
            "Sandbox base schema differs from published schema. Confirm drift override on merge or sync base."
          )}
        </span>
        {sandbox.base_schema_hash && (
          <Badge variant="warning" className="font-mono-tech">
            {sandbox.base_schema_hash.slice(0, 12)}
          </Badge>
        )}
      </div>

      {canRefresh && onRefreshBase && (
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="h-7 px-2.5 text-[11px] border-amber-500/50"
          disabled={refreshing}
          onClick={onRefreshBase}
          data-testid="schema-drift-refresh-btn"
        >
          <RefreshCw
            className={`h-3 w-3 ${refreshing ? "animate-spin" : ""}`}
          />
          {tx("同步基线", "Sync Base")}
        </Button>
      )}
    </div>
  );
}
