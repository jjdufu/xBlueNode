import { Cable, Layers, Network } from "lucide-react";
import { useI18n } from "@/i18n";
import type { AxqlCompilePlan } from "@/lib/api/analytics";
import { Badge } from "@/components/ui/primitives";

export interface FederatedFacetBadgeProps {
  plan: AxqlCompilePlan | null;
}

export function FederatedFacetBadge({ plan }: FederatedFacetBadgeProps) {
  const { tx, tEnum } = useI18n();
  if (!plan) return null;

  const liveSources = Array.isArray(plan.federated_live_sources)
    ? plan.federated_live_sources.filter(Boolean)
    : [];
  const views = Array.isArray(plan.referenced_views)
    ? plan.referenced_views.filter(Boolean)
    : [];
  const returnsGraph = Boolean(plan.returns_graph);

  if (liveSources.length === 0 && views.length === 0 && !returnsGraph) {
    return null;
  }

  return (
    <div
      className="inline-flex flex-wrap items-center gap-1.5"
      data-testid="federated-facet-badges"
    >
      {liveSources.length > 0 && (
        <Badge
          variant="xblue"
          data-testid="axql-federated-live-badge"
          className="gap-1 font-mono-tech"
        >
          <Cable className="h-3 w-3 shrink-0" />
          <span className="font-sans">{tEnum("FEDERATED_LIVE")}:</span>
          <span>{liveSources.join(", ")}</span>
        </Badge>
      )}

      {views.length > 0 && (
        <Badge
          variant="outline"
          data-testid="axql-referenced-views-badge"
          className="gap-1 font-mono-tech"
        >
          <Layers className="h-3 w-3 text-xblue shrink-0" />
          <span className="font-sans">{tx("参数视图", "Views")}:</span>
          <span>{views.join(", ")}</span>
        </Badge>
      )}

      {returnsGraph && (
        <Badge
          variant="success"
          data-testid="axql-returns-graph-badge"
          className="gap-1"
        >
          <Network className="h-3 w-3 shrink-0" />
          <span>{tx("拓扑结果", "Topology")}</span>
        </Badge>
      )}
    </div>
  );
}
