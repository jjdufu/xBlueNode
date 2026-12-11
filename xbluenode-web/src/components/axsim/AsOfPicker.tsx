import { Clock, X } from "lucide-react";
import { Badge, Button, Input } from "@/components/ui/primitives";
import { useI18n } from "@/i18n";

export interface AsOfPickerProps {
  readonly value: string;
  readonly onChange: (nextIso: string) => void;
}

function isoToDatetimeLocal(iso: string): string {
  if (!iso) return "";
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${dt.getFullYear()}-${pad(dt.getMonth() + 1)}-${pad(dt.getDate())}T${pad(
    dt.getHours()
  )}:${pad(dt.getMinutes())}`;
}

export function AsOfPicker({ value, onChange }: AsOfPickerProps) {
  const { tx } = useI18n();
  const localVal = isoToDatetimeLocal(value);

  const applyOffsetHours = (hoursAgo: number) => {
    const dt = new Date(Date.now() - hoursAgo * 3600 * 1000);
    dt.setSeconds(0, 0);
    onChange(dt.toISOString());
  };

  return (
    <div
      className="rounded-md border border-border bg-muted/20 p-3 space-y-2"
      data-testid="sandbox-as-of-picker"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-xs font-medium">
          <Clock className="h-3.5 w-3.5 text-xblue" />
          <span>{tx("历史时点", "Point-in-Time")}</span>
          <Badge variant={value ? "xblue" : "outline"}>
            {value
              ? tx("时点回溯", "Time-Travel")
              : tx("实时基线", "Live Baseline")}
          </Badge>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-6 px-2 text-[11px]"
            onClick={() => applyOffsetHours(1)}
            data-testid="as-of-preset-1h"
          >
            -1h
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-6 px-2 text-[11px]"
            onClick={() => applyOffsetHours(24)}
            data-testid="as-of-preset-24h"
          >
            -24h
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-6 px-2 text-[11px]"
            onClick={() => applyOffsetHours(24 * 7)}
            data-testid="as-of-preset-7d"
          >
            -7d
          </Button>
          {value && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 px-2 text-[11px]"
              onClick={() => onChange("")}
              data-testid="sandbox-as-of-clear-btn"
            >
              <X className="h-3 w-3" />
              {tx("清除", "Clear")}
            </Button>
          )}
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Input
          type="datetime-local"
          value={localVal}
          onChange={(e) => {
            const raw = e.target.value;
            if (!raw) {
              onChange("");
              return;
            }
            const parsed = new Date(raw);
            if (!Number.isNaN(parsed.getTime())) {
              onChange(parsed.toISOString());
            }
          }}
          data-testid="sandbox-as-of-input"
          className="h-8 max-w-xs text-xs font-mono-tech"
        />
        {value && (
          <span
            className="text-[11px] font-mono-tech text-muted-foreground"
            data-testid="sandbox-as-of-iso"
          >
            {value}
          </span>
        )}
      </div>
    </div>
  );
}
