import { ShieldCheck } from "lucide-react";
import { useI18n } from "@/i18n";
import { Badge } from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface AuthorityRankBadgeProps {
  rank?: number | null;
  className?: string;
}

export function AuthorityRankBadge({
  rank,
  className,
}: AuthorityRankBadgeProps) {
  const { tx } = useI18n();
  const normalized =
    typeof rank === "number" && Number.isFinite(rank)
      ? Math.min(1000, Math.max(1, Math.round(rank)))
      : 100;

  const variant =
    normalized >= 800
      ? "xblue"
      : normalized >= 500
        ? "success"
        : "outline";

  return (
    <Badge
      variant={variant}
      data-testid="authority-rank-badge"
      data-rank={normalized}
      className={cn("gap-1 font-mono-tech tabular-nums", className)}
    >
      <ShieldCheck className="h-3 w-3 shrink-0" />
      <span>{tx(`权威 ${normalized}`, `Rank ${normalized}`)}</span>
    </Badge>
  );
}
