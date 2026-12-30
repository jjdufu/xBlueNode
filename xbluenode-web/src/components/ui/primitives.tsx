import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Eye,
  EyeOff,
  Minus,
  Plus,
  Search,
  X,
} from "lucide-react";
import { translateEnum, useI18n } from "@/i18n";
import { cn } from "@/lib/utils";

export function AutoThemeIcon({
  className,
  ...props
}: React.SVGProps<SVGSVGElement>) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.85}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={cn("h-4 w-4 shrink-0", className)}
      {...props}
    >
      <path d="M12 2.2L14.8 5H19V9.2L21.8 12L19 14.8V19H14.8L12 21.8L9.2 19H5V14.8L2.2 12L5 9.2V5H9.2L12 2.2Z" />
      <path d="M9.4 15.3L12 8.3L14.6 15.3" />
      <path d="M10.25 13.35H13.75" />
    </svg>
  );
}

export function Card({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn(
        "rounded-xl border border-border bg-card text-card-foreground shadow-[0_1px_2px_rgba(15,23,42,0.025)] dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.055)]",
        className
      )}
      {...props}
    />
  );
}

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "outline" | "ghost" | "danger";
  size?: "sm" | "md" | "lg";
  active?: boolean;
}

export function Button({
  variant = "primary",
  size = "md",
  active = false,
  className,
  ...props
}: ButtonProps) {
  return (
    <button
      className={cn(
        "inline-flex items-center justify-center gap-1.5 rounded-md font-medium whitespace-nowrap shrink-0 transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-xblue/45 disabled:pointer-events-none cursor-pointer",
        size === "sm" && "h-7 px-2.5 text-xs",
        size === "md" && "h-8 px-3 text-xs",
        size === "lg" && "h-9 px-4 text-sm",
        variant === "primary" &&
          "bg-primary text-primary-foreground border border-white/12 shadow-[0_1px_2px_rgba(0,0,0,0.14),inset_0_1px_0_rgba(255,255,255,0.2)] hover:bg-primary-hover hover:-translate-y-[1px] hover:shadow-[0_4px_12px_color-mix(in_srgb,var(--primary)_42%,transparent),inset_0_1px_0_rgba(255,255,255,0.28)] active:translate-y-0 active:scale-[0.97] disabled:bg-muted disabled:text-muted-foreground disabled:border-border disabled:shadow-none",
        variant === "outline" &&
          (active
            ? "border border-xblue/45 bg-xblue-soft text-xblue hover:bg-xblue-soft-hover hover:-translate-y-[1px] active:translate-y-0 active:scale-[0.97] disabled:opacity-45"
            : "border border-control-border bg-control-bg text-foreground/95 hover:bg-control-hover hover:text-foreground hover:border-border-hover hover:-translate-y-[1px] hover:shadow-[0_3px_8px_rgba(15,23,42,0.07)] dark:hover:shadow-[0_4px_12px_rgba(0,0,0,0.38)] active:translate-y-0 active:scale-[0.97] active:shadow-none disabled:opacity-50"),
        variant === "ghost" &&
          (active
            ? "bg-xblue-soft text-xblue hover:bg-xblue-soft-hover active:scale-[0.97] disabled:opacity-45"
            : "text-muted-foreground hover:bg-hover-bg hover:text-foreground active:bg-active-bg active:scale-[0.97] disabled:opacity-45"),
        variant === "danger" &&
          "border border-[var(--status-err-border)] bg-[var(--status-err-bg)] text-[var(--status-err-fg)] hover:brightness-110 hover:-translate-y-[1px] active:translate-y-0 active:scale-[0.97] disabled:opacity-45",
        className
      )}
      {...props}
    />
  );
}

export interface IconButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  size?: "xs" | "sm" | "md";
  active?: boolean;
}

export function IconButton({
  size = "md",
  active = false,
  className,
  ...props
}: IconButtonProps) {
  return (
    <button
      type="button"
      className={cn(
        "inline-flex items-center justify-center rounded-lg transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-xblue/45 [&_svg]:transition-transform [&_svg]:duration-150 hover:[&_svg]:scale-108 active:scale-[0.94] disabled:pointer-events-none disabled:opacity-45 cursor-pointer",
        size === "xs"
          ? "h-6 w-6 rounded-md"
          : size === "sm"
            ? "h-7 w-7"
            : "h-8 w-8",
        active
          ? "bg-xblue-soft text-xblue hover:bg-xblue-soft-hover"
          : "text-foreground/78 hover:text-foreground hover:bg-hover-bg active:bg-active-bg",
        className
      )}
      {...props}
    />
  );
}

export type AlertBannerVariant = "error" | "warning" | "success" | "info";

export interface AlertBannerProps extends React.HTMLAttributes<HTMLDivElement> {
  variant?: AlertBannerVariant;
  action?: React.ReactNode;
}

export function AlertBanner({
  variant = "error",
  action,
  className,
  children,
  ...props
}: AlertBannerProps) {
  const isUrgent = variant === "error" || variant === "warning";
  return (
    <div
      role={isUrgent ? "alert" : "status"}
      className={cn(
        "flex items-center justify-between gap-2.5 rounded-md border px-3 py-2 text-xs",
        variant === "error" &&
          "border-[var(--status-err-border)] bg-[var(--status-err-bg)] text-[var(--status-err-fg)]",
        variant === "warning" &&
          "border-[var(--status-warn-border)] bg-[var(--status-warn-bg)] text-[var(--status-warn-fg)]",
        variant === "success" &&
          "border-[var(--status-ok-border)] bg-[var(--status-ok-bg)] text-[var(--status-ok-fg)]",
        variant === "info" &&
          "border-xblue/35 bg-xblue-soft text-foreground",
        className
      )}
      {...props}
    >
      <div className="min-w-0 flex-1 break-words">{children}</div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </div>
  );
}

export interface TooltipProps {
  content: React.ReactNode;
  children: React.ReactNode;
  side?: "top" | "bottom" | "left" | "right";
  delayMs?: number;
  disabled?: boolean;
  className?: string;
}

export function Tooltip({
  content,
  children,
  side = "top",
  delayMs = 380,
  disabled = false,
  className,
}: TooltipProps) {
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLSpanElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const tipId = useId();

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const updatePosition = useCallback(() => {
    const el = triggerRef.current;
    if (!el || typeof window === "undefined") return;
    const rect = el.getBoundingClientRect();
    const gap = 6;
    let top = rect.top - gap;
    let left = rect.left + rect.width / 2;
    if (side === "bottom") {
      top = rect.bottom + gap;
    } else if (side === "left") {
      top = rect.top + rect.height / 2;
      left = rect.left - gap;
    } else if (side === "right") {
      top = rect.top + rect.height / 2;
      left = rect.right + gap;
    }
    const clampedLeft = Math.max(12, Math.min(window.innerWidth - 12, left));
    const clampedTop = Math.max(12, Math.min(window.innerHeight - 12, top));
    setCoords({ top: clampedTop, left: clampedLeft });
  }, [side]);

  const scheduleOpen = useCallback(
    (immediate = false) => {
      if (disabled || !content) return;
      clearTimer();
      if (immediate) {
        updatePosition();
        setOpen(true);
        return;
      }
      timerRef.current = window.setTimeout(() => {
        updatePosition();
        setOpen(true);
      }, delayMs);
    },
    [clearTimer, content, delayMs, disabled, updatePosition]
  );

  const close = useCallback(() => {
    clearTimer();
    setOpen(false);
  }, [clearTimer]);

  useEffect(() => clearTimer, [clearTimer]);

  useEffect(() => {
    if (!open) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") close();
    };
    const onScrollOrResize = () => close();
    window.addEventListener("keydown", onKey);
    window.addEventListener("scroll", onScrollOrResize, true);
    window.addEventListener("resize", onScrollOrResize);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onScrollOrResize, true);
      window.removeEventListener("resize", onScrollOrResize);
    };
  }, [open, close]);

  const transformClass =
    side === "bottom"
      ? "-translate-x-1/2"
      : side === "left"
        ? "-translate-x-full -translate-y-1/2"
        : side === "right"
          ? "-translate-y-1/2"
          : "-translate-x-1/2 -translate-y-full";

  return (
    <span
      ref={triggerRef}
      className={cn("inline-flex", className)}
      aria-describedby={open ? tipId : undefined}
      onMouseEnter={() => scheduleOpen(false)}
      onMouseLeave={close}
      onFocus={() => scheduleOpen(true)}
      onBlur={close}
    >
      {children}
      {open && coords && typeof document !== "undefined"
        ? createPortal(
            <span
              id={tipId}
              role="tooltip"
              style={{ top: coords.top, left: coords.left }}
              className={cn(
                "pointer-events-none fixed z-[80] max-w-[260px] rounded-md border border-border bg-card px-2 py-1 text-[11px] font-medium text-foreground shadow-lg whitespace-normal break-words",
                transformClass
              )}
            >
              {content}
            </span>,
            document.body
          )
        : null}
    </span>
  );
}

export interface ActionChipProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  active?: boolean;
  size?: "xs" | "sm";
}

export function ActionChip({
  active = false,
  size = "sm",
  className,
  ...props
}: ActionChipProps) {
  return (
    <button
      type="button"
      className={cn(
        "inline-flex items-center gap-1.5 rounded-md border font-medium whitespace-nowrap shrink-0 transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-xblue/45 disabled:pointer-events-none disabled:opacity-45 cursor-pointer",
        size === "xs" ? "h-6 px-2 text-[11px]" : "h-7 px-2.5 text-xs",
        active
          ? "border-xblue/45 bg-xblue-soft text-xblue hover:bg-xblue-soft-hover hover:-translate-y-[1px] active:translate-y-0 active:scale-[0.97]"
          : "border-control-border bg-control-bg text-foreground/95 hover:bg-control-hover hover:border-border-hover hover:text-foreground hover:-translate-y-[1px] active:translate-y-0 active:scale-[0.97]",
        className
      )}
      {...props}
    />
  );
}

export function Badge({
  variant = "neutral",
  className,
  ...props
}: React.HTMLAttributes<HTMLSpanElement> & {
  variant?: "neutral" | "xblue" | "outline" | "success" | "warning" | "danger";
}) {
  return (
    <span
      className={cn(
        "inline-flex items-center rounded-md border px-1.5 py-0.5 text-[11px] font-sans font-medium whitespace-nowrap shrink-0",
        variant === "neutral" && "border-border bg-muted text-foreground/90",
        variant === "xblue" && "border-xblue/35 bg-xblue-soft text-xblue",
        variant === "outline" && "border-control-border bg-muted/75 text-foreground/86",
        variant === "success" &&
          "border-[var(--status-ok-border)] bg-[var(--status-ok-bg)] text-[var(--status-ok-fg)]",
        variant === "warning" &&
          "border-[var(--status-warn-border)] bg-[var(--status-warn-bg)] text-[var(--status-warn-fg)]",
        variant === "danger" &&
          "border-[var(--status-err-border)] bg-[var(--status-err-bg)] text-[var(--status-err-fg)]",
        className
      )}
      {...props}
    />
  );
}

export function StatText({
  label,
  value,
  className,
}: {
  label: React.ReactNode;
  value: React.ReactNode;
  className?: string;
}) {
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 text-xs text-muted-foreground whitespace-nowrap",
        className
      )}
    >
      <span>{label}</span>
      <span className="font-mono-tech font-semibold text-foreground tabular-nums">
        {value}
      </span>
    </span>
  );
}

export function StatusBadge({
  status,
  className,
  ...props
}: React.HTMLAttributes<HTMLSpanElement> & {
  status: string | null | undefined;
}) {
  const { locale } = useI18n();
  const upper = (status ?? "").toUpperCase();
  let variant: "neutral" | "xblue" | "outline" | "success" | "warning" | "danger" =
    "outline";
  if (
    [
      "ONLINE",
      "OK",
      "READY",
      "HEALTHY",
      "SUCCEEDED",
      "ACTIVE",
      "ENABLED",
      "PUBLISHED",
      "VERIFIED",
      "COMMITTED",
      "DONE",
      "RESOLVED",
      "APPROVED",
      "CONNECTED",
    ].includes(upper)
  ) {
    variant = "success";
  } else if (
    ["RUNNING", "IN_PROGRESS", "LIVE", "ACK", "ACKED"].includes(upper)
  ) {
    variant = "xblue";
  } else if (
    [
      "WARN",
      "WARNING",
      "PENDING",
      "WAITING_APPROVAL",
      "DRAFT",
      "DEGRADED",
      "SUPPRESSED",
    ].includes(upper)
  ) {
    variant = "warning";
  } else if (
    [
      "FAILED",
      "ERROR",
      "CRITICAL",
      "UNHEALTHY",
      "OFFLINE",
      "BLOCKED",
      "LOCKED",
      "REJECTED",
    ].includes(upper)
  ) {
    variant = "danger";
  } else if (status) {
    variant = "neutral";
  }

  const showGlyph =
    variant === "success" ||
    variant === "xblue" ||
    variant === "warning" ||
    variant === "danger";

  return (
    <Badge variant={variant} className={cn(showGlyph && "gap-1", className)} {...props}>
      {variant === "success" && (
        <Check aria-hidden="true" className="h-3 w-3 stroke-[2.5] shrink-0" />
      )}
      {variant === "xblue" && (
        <span
          aria-hidden="true"
          className="h-2 w-2 rounded-full border-[1.75px] border-current shrink-0"
        />
      )}
      {variant === "warning" && (
        <AlertTriangle
          aria-hidden="true"
          className="h-3 w-3 stroke-[2.25] shrink-0"
        />
      )}
      {variant === "danger" && (
        <X aria-hidden="true" className="h-3 w-3 stroke-[2.5] shrink-0" />
      )}
      {translateEnum(status, locale)}
    </Badge>
  );
}

export function Input({
  className,
  ...props
}: React.InputHTMLAttributes<HTMLInputElement>) {
  return (
    <input
      className={cn(
        "flex h-8 w-full rounded-md border border-control-border bg-control-bg px-2.5 py-1 text-xs placeholder:text-muted-foreground transition-all duration-150 hover:bg-control-hover hover:border-border-hover focus:outline-none focus:bg-card focus:border-xblue focus:ring-2 focus:ring-xblue/25 disabled:opacity-50",
        className
      )}
      {...props}
    />
  );
}

export function PasswordInput({
  className,
  ...props
}: Omit<React.InputHTMLAttributes<HTMLInputElement>, "type">) {
  const [visible, setVisible] = useState(false);
  const { tx } = useI18n();
  return (
    <div className="relative flex items-center w-full">
      <Input
        {...props}
        type={visible ? "text" : "password"}
        className={cn("pr-9", className)}
      />
      <button
        type="button"
        tabIndex={-1}
        onClick={() => setVisible((v) => !v)}
        aria-label={
          visible
            ? tx("隐藏口令", "Hide password")
            : tx("显示口令", "Show password")
        }
        className="absolute right-1.5 inline-flex h-6 w-6 items-center justify-center rounded text-muted-foreground hover:text-foreground cursor-pointer"
      >
        {visible ? (
          <EyeOff className="h-3.5 w-3.5" />
        ) : (
          <Eye className="h-3.5 w-3.5" />
        )}
      </button>
    </div>
  );
}

export interface SelectOptionItem {
  readonly value: string;
  readonly label: React.ReactNode;
  readonly text: string;
  readonly disabled?: boolean;
  readonly dotColor?: string;
  readonly icon?: React.ReactNode;
  readonly group?: string;
}

function flattenNodeText(node: React.ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") {
    return "";
  }
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return node.map(flattenNodeText).join("");
  }
  if (React.isValidElement<{ children?: React.ReactNode }>(node)) {
    return flattenNodeText(node.props.children);
  }
  return "";
}

interface ParsedOptionElementProps {
  value?: string | number;
  disabled?: boolean;
  label?: string;
  children?: React.ReactNode;
  "data-dot"?: string;
}

function parseSelectChildren(
  children: React.ReactNode,
  group?: string
): SelectOptionItem[] {
  const out: SelectOptionItem[] = [];
  React.Children.forEach(children, (child) => {
    if (!React.isValidElement<ParsedOptionElementProps>(child)) {
      return;
    }
    if (child.type === React.Fragment) {
      out.push(...parseSelectChildren(child.props.children, group));
      return;
    }
    if (child.type === "optgroup") {
      const nextGroup =
        typeof child.props.label === "string" ? child.props.label : group;
      out.push(...parseSelectChildren(child.props.children, nextGroup));
      return;
    }
    if (child.type === "option") {
      const text = flattenNodeText(child.props.children).trim();
      const rawValue =
        child.props.value !== undefined ? String(child.props.value) : text;
      out.push({
        value: rawValue,
        label: child.props.children ?? rawValue,
        text: text || rawValue,
        disabled: Boolean(child.props.disabled),
        dotColor: child.props["data-dot"],
        group,
      });
    }
  });
  return out;
}

export interface CustomSelectProps
  extends Omit<
    React.SelectHTMLAttributes<HTMLSelectElement>,
    "multiple" | "size"
  > {
  options?: readonly SelectOptionItem[];
  searchable?: boolean;
  placeholder?: string;
  "data-testid"?: string;
}

export function Select({
  className,
  children,
  options: explicitOptions,
  value,
  defaultValue,
  onChange,
  disabled,
  searchable,
  placeholder,
  id,
  name,
  title,
  "aria-label": ariaLabel,
  "data-testid": testId,
}: CustomSelectProps) {
  const { tx } = useI18n();
  const parsedOptions = useMemo(
    () =>
      explicitOptions
        ? [...explicitOptions]
        : parseSelectChildren(children),
    [explicitOptions, children]
  );

  const [internalVal, setInternalVal] = useState<string>(() =>
    defaultValue !== undefined
      ? String(defaultValue)
      : (parsedOptions[0]?.value ?? "")
  );

  const currentValue =
    value !== undefined ? String(value) : internalVal;

  const selectedOption =
    parsedOptions.find((o) => o.value === currentValue) ??
    parsedOptions[0] ??
    null;

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [menuPos, setMenuPos] = useState<{
    top: number;
    left: number;
    minWidth: number;
    maxWidth: number;
    maxHeight: number;
  }>({ top: 0, left: 0, minWidth: 140, maxWidth: 260, maxHeight: 280 });
  const [hoverTip, setHoverTip] = useState<{
    text: string;
    top: number;
    left?: number;
    right?: number;
    placement: "above" | "below" | "side";
  } | null>(null);

  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const triggerLabelRef = useRef<HTMLSpanElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const hasExplicitWidth = Boolean(
    className && /\b(w-|max-w-|flex-1|grow|col-span-)/.test(className)
  );

  const clearHoverTip = useCallback(() => {
    setHoverTip(null);
  }, []);

  const showHoverTipIfTruncated = useCallback(
    (
      anchorEl: HTMLElement,
      labelEl: HTMLElement | null,
      fullText: string,
      mode: "trigger" | "option"
    ) => {
      const text = fullText.trim();
      if (!text || !labelEl || typeof window === "undefined") {
        setHoverTip(null);
        return;
      }
      if (labelEl.scrollWidth <= labelEl.clientWidth + 1) {
        setHoverTip(null);
        return;
      }
      const rect = anchorEl.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const estTipWidth = Math.min(380, Math.max(180, text.length * 9 + 24));
      if (mode === "option") {
        const spaceRight = vw - rect.right - 12;
        const spaceLeft = rect.left - 12;
        if (spaceRight >= Math.min(estTipWidth, 220)) {
          setHoverTip({
            text,
            top: Math.max(8, Math.min(Math.round(rect.top), vh - 48)),
            left: Math.round(rect.right + 8),
            placement: "side",
          });
          return;
        }
        if (spaceLeft >= 180) {
          setHoverTip({
            text,
            top: Math.max(8, Math.min(Math.round(rect.top), vh - 48)),
            right: Math.max(8, Math.round(vw - rect.left + 8)),
            placement: "side",
          });
          return;
        }
      }
      const left = Math.max(8, Math.min(Math.round(rect.left), vw - estTipWidth - 8));
      const openAbove = rect.top >= 48;
      setHoverTip({
        text,
        top: openAbove ? Math.round(rect.top - 6) : Math.round(rect.bottom + 6),
        left,
        placement: openAbove ? "above" : "below",
      });
    },
    []
  );

  const enableSearch = searchable ?? parsedOptions.length > 10;

  const filteredOptions = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return parsedOptions;
    return parsedOptions.filter(
      (opt) =>
        opt.text.toLowerCase().includes(q) ||
        opt.value.toLowerCase().includes(q)
    );
  }, [parsedOptions, query]);

  const updatePosition = useCallback(() => {
    const btn = triggerRef.current;
    if (!btn || typeof window === "undefined") return;
    const rect = btn.getBoundingClientRect();
    const viewportH = window.innerHeight;
    const viewportW = window.innerWidth;
    const spaceBelow = viewportH - rect.bottom - 12;
    const spaceAbove = rect.top - 12;
    const desiredHeight = Math.min(
      300,
      Math.max(120, parsedOptions.length * 30 + (enableSearch ? 44 : 10))
    );
    const openUpward = spaceBelow < 180 && spaceAbove > spaceBelow;
    const maxHeight = Math.max(
      120,
      Math.min(300, openUpward ? spaceAbove : spaceBelow)
    );
    const triggerW = Math.round(rect.width);
    const maxAllowed = Math.max(140, viewportW - 16);
    const minWidth = Math.min(Math.max(120, triggerW), maxAllowed);
    const maxWidth = Math.min(Math.max(triggerW, 260), maxAllowed);
    const left = Math.max(
      8,
      Math.min(Math.round(rect.left), viewportW - maxWidth - 8)
    );
    const top = openUpward
      ? Math.max(8, Math.round(rect.top - Math.min(desiredHeight, maxHeight) - 4))
      : Math.round(rect.bottom + 4);
    setMenuPos({ top, left, minWidth, maxWidth, maxHeight });
  }, [parsedOptions.length, enableSearch]);

  const commitValue = useCallback(
    (nextValue: string) => {
      if (value === undefined) {
        setInternalVal(nextValue);
      }
      setOpen(false);
      setQuery("");
      setHoverTip(null);
      if (onChange) {
        const syntheticEvent = {
          target: { value: nextValue, name: name ?? "" },
          currentTarget: { value: nextValue, name: name ?? "" },
          preventDefault: () => {},
          stopPropagation: () => {},
        } as unknown as React.ChangeEvent<HTMLSelectElement>;
        onChange(syntheticEvent);
      }
    },
    [value, onChange, name]
  );

  useEffect(() => {
    if (!open) {
      setHoverTip(null);
      return;
    }
    updatePosition();
    const selectedIdx = filteredOptions.findIndex(
      (o) => o.value === currentValue
    );
    setActiveIndex(selectedIdx >= 0 ? selectedIdx : 0);
    if (enableSearch) {
      requestAnimationFrame(() => {
        searchInputRef.current?.focus();
      });
    }
    const onMouseDown = (ev: MouseEvent) => {
      const target = ev.target as Node | null;
      if (
        target &&
        !triggerRef.current?.contains(target) &&
        !menuRef.current?.contains(target)
      ) {
        setOpen(false);
        setQuery("");
        setHoverTip(null);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.stopPropagation();
        setOpen(false);
        setQuery("");
        setHoverTip(null);
        triggerRef.current?.focus();
      }
    };
    const onViewportChange = () => {
      setHoverTip(null);
      updatePosition();
    };
    window.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onViewportChange);
    window.addEventListener("scroll", onViewportChange, true);
    return () => {
      window.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
    };
  }, [open, updatePosition, enableSearch, filteredOptions, currentValue]);

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (disabled) return;
    if (!open) {
      if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
        e.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIndex((prev) =>
        filteredOptions.length === 0 ? 0 : (prev + 1) % filteredOptions.length
      );
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIndex((prev) =>
        filteredOptions.length === 0
          ? 0
          : (prev - 1 + filteredOptions.length) % filteredOptions.length
      );
    } else if (e.key === "Enter") {
      e.preventDefault();
      const targetOpt = filteredOptions[activeIndex];
      if (targetOpt && !targetOpt.disabled) {
        commitValue(targetOpt.value);
      }
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-label={ariaLabel}
        title={title}
        disabled={disabled}
        data-testid={testId}
        data-value={currentValue}
        data-full-text={selectedOption?.text ?? ""}
        onMouseEnter={(e) => {
          if (!open && selectedOption?.text) {
            showHoverTipIfTruncated(
              e.currentTarget,
              triggerLabelRef.current,
              selectedOption.text,
              "trigger"
            );
          }
        }}
        onMouseLeave={clearHoverTip}
        onClick={() => {
          if (!disabled) {
            setHoverTip(null);
            setOpen((v) => !v);
          }
        }}
        onKeyDown={handleKeyDown}
        className={cn(
          "inline-flex h-8 min-w-0 max-w-full overflow-hidden items-center justify-between gap-2 rounded-md border border-control-border bg-control-bg px-2.5 py-1 text-xs text-foreground transition-all duration-150 hover:bg-control-hover hover:border-border-hover focus:outline-none focus:bg-card focus:ring-2 focus:ring-xblue/25 disabled:opacity-50 disabled:pointer-events-none cursor-pointer text-left",
          !hasExplicitWidth && "max-w-[220px]",
          open && "bg-card ring-2 ring-xblue/25 border-xblue",
          className
        )}
      >
        <span className="inline-flex items-center gap-1.5 min-w-0 flex-1 overflow-hidden">
          {selectedOption?.dotColor && (
            <span
              className="h-2 w-2 rounded-full shrink-0"
              style={{ backgroundColor: selectedOption.dotColor }}
            />
          )}
          {selectedOption?.icon && (
            <span className="shrink-0 text-muted-foreground">
              {selectedOption.icon}
            </span>
          )}
          <span
            ref={triggerLabelRef}
            data-select-label="true"
            className="truncate block min-w-0"
          >
            {selectedOption ? (
              selectedOption.label
            ) : (
              <span className="text-muted-foreground">
                {placeholder ?? tx("请选择", "Select")}
              </span>
            )}
          </span>
        </span>
        <ChevronDown
          className={cn(
            "h-3.5 w-3.5 text-muted-foreground shrink-0 transition-transform",
            open && "rotate-180"
          )}
        />
      </button>

      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            aria-label={ariaLabel}
            data-testid={testId ? `${testId}-listbox` : undefined}
            style={{
              position: "fixed",
              top: `${menuPos.top}px`,
              left: `${menuPos.left}px`,
              minWidth: `${menuPos.minWidth}px`,
              maxWidth: `${menuPos.maxWidth}px`,
              zIndex: 80,
            }}
            className="rounded-lg border border-border bg-card text-card-foreground shadow-xl overflow-hidden"
          >
            {enableSearch && (
              <div className="flex items-center gap-1.5 border-b border-border-subtle px-2.5 py-1.5 bg-muted/30">
                <Search className="h-3.5 w-3.5 text-muted-foreground shrink-0" />
                <input
                  ref={searchInputRef}
                  type="text"
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value);
                    setActiveIndex(0);
                  }}
                  onKeyDown={handleKeyDown}
                  placeholder={tx("搜索选项…", "Filter options…")}
                  className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground focus:outline-none"
                />
              </div>
            )}
            <div
              style={{ maxHeight: `${menuPos.maxHeight}px` }}
              onScroll={clearHoverTip}
              className="overflow-y-auto p-1 space-y-0.5"
            >
              {filteredOptions.length === 0 ? (
                <div className="px-2.5 py-3 text-center text-xs text-muted-foreground">
                  {tx("无匹配项", "No matches")}
                </div>
              ) : (
                filteredOptions.map((opt, idx) => {
                  const selected = opt.value === currentValue;
                  const highlighted = idx === activeIndex;
                  const prevGroup =
                    idx > 0 ? filteredOptions[idx - 1]?.group : undefined;
                  const showGroup = opt.group && opt.group !== prevGroup;
                  return (
                    <React.Fragment key={`${opt.value}-${idx}`}>
                      {showGroup && (
                        <div className="px-2 pt-1.5 pb-0.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground truncate">
                          {opt.group}
                        </div>
                      )}
                      <button
                        type="button"
                        role="option"
                        aria-selected={selected}
                        aria-label={opt.text}
                        disabled={opt.disabled}
                        data-option-value={opt.value}
                        data-full-text={opt.text}
                        onMouseEnter={(e) => {
                          setActiveIndex(idx);
                          const lbl = e.currentTarget.querySelector<HTMLElement>(
                            '[data-select-label="true"]'
                          );
                          showHoverTipIfTruncated(
                            e.currentTarget,
                            lbl,
                            opt.text,
                            "option"
                          );
                        }}
                        onMouseLeave={clearHoverTip}
                        onClick={() => {
                          if (!opt.disabled) {
                            commitValue(opt.value);
                          }
                        }}
                        className={cn(
                          "w-full min-w-0 flex items-center justify-between gap-2 rounded-md px-2 py-1.5 text-xs text-left transition-colors disabled:opacity-40 disabled:pointer-events-none cursor-pointer",
                          selected
                            ? "bg-xblue-soft text-xblue font-medium hover:bg-xblue-soft-hover"
                            : highlighted
                              ? "bg-hover-bg text-foreground"
                              : "text-foreground hover:bg-hover-bg"
                        )}
                      >
                        <span className="inline-flex items-center gap-1.5 min-w-0 flex-1 overflow-hidden">
                          {opt.dotColor && (
                            <span
                              className="h-2 w-2 rounded-full shrink-0"
                              style={{ backgroundColor: opt.dotColor }}
                            />
                          )}
                          {opt.icon && (
                            <span className="shrink-0">{opt.icon}</span>
                          )}
                          <span
                            data-select-label="true"
                            className="truncate block min-w-0"
                          >
                            {opt.label}
                          </span>
                        </span>
                        {selected && (
                          <Check className="h-3.5 w-3.5 text-xblue shrink-0" />
                        )}
                      </button>
                    </React.Fragment>
                  );
                })
              )}
            </div>
          </div>,
          document.body
        )}

      {hoverTip &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            role="tooltip"
            data-testid="select-hover-tooltip"
            style={{
              position: "fixed",
              top: `${hoverTip.top}px`,
              ...(hoverTip.left !== undefined ? { left: `${hoverTip.left}px` } : {}),
              ...(hoverTip.right !== undefined ? { right: `${hoverTip.right}px` } : {}),
              transform:
                hoverTip.placement === "above" ? "translateY(-100%)" : undefined,
              zIndex: 95,
            }}
            className="pointer-events-none max-w-[380px] rounded-md border border-zinc-700 bg-zinc-900 text-zinc-50 dark:border-zinc-300 dark:bg-zinc-100 dark:text-zinc-950 px-2.5 py-1.5 text-xs font-medium leading-snug shadow-2xl break-words"
          >
            {hoverTip.text}
          </div>,
          document.body
        )}
    </>
  );
}

export function NumberInput({
  value,
  onChange,
  min,
  max,
  step = 1,
  disabled,
  className,
  "aria-label": ariaLabel,
  "data-testid": testId,
}: {
  value: number;
  onChange: (next: number) => void;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  className?: string;
  "aria-label"?: string;
  "data-testid"?: string;
}) {
  const { tx } = useI18n();
  const clamp = (n: number): number => {
    let next = n;
    if (min !== undefined && next < min) next = min;
    if (max !== undefined && next > max) next = max;
    return next;
  };

  return (
    <div
      className={cn(
        "flex w-full min-w-0 h-8 items-center rounded-md border border-border-subtle bg-control-bg transition-colors hover:bg-control-hover hover:border-border-hover overflow-hidden focus-within:bg-card focus-within:border-xblue focus-within:ring-2 focus-within:ring-xblue/25",
        disabled && "opacity-50 pointer-events-none",
        className
      )}
    >
      <button
        type="button"
        tabIndex={-1}
        aria-label={tx("减少", "Decrease")}
        disabled={disabled || (min !== undefined && value <= min)}
        onClick={() => onChange(clamp(Number((value - step).toFixed(6))))}
        className="inline-flex h-full w-5 items-center justify-center text-muted-foreground hover:bg-hover-bg hover:text-foreground active:bg-active-bg disabled:opacity-35 cursor-pointer shrink-0 transition-colors"
      >
        <Minus className="h-3 w-3" />
      </button>
      <input
        type="number"
        aria-label={ariaLabel}
        data-testid={testId}
        disabled={disabled}
        min={min}
        max={max}
        step={step}
        value={Number.isFinite(value) ? value : 0}
        onChange={(e) => {
          const parsed = Number(e.target.value);
          if (Number.isFinite(parsed)) {
            onChange(clamp(parsed));
          }
        }}
        className="w-full min-w-0 flex-1 bg-transparent px-1 text-center text-xs font-mono-tech tabular-nums text-foreground focus:outline-none"
      />
      <button
        type="button"
        tabIndex={-1}
        aria-label={tx("增加", "Increase")}
        disabled={disabled || (max !== undefined && value >= max)}
        onClick={() => onChange(clamp(Number((value + step).toFixed(6))))}
        className="inline-flex h-full w-5 items-center justify-center text-muted-foreground hover:bg-hover-bg hover:text-foreground active:bg-active-bg disabled:opacity-35 cursor-pointer shrink-0 transition-colors"
      >
        <Plus className="h-3 w-3" />
      </button>
    </div>
  );
}

export function Switch({
  checked,
  onCheckedChange,
  disabled,
  id,
  "aria-label": ariaLabel,
  "data-testid": testId,
}: {
  checked: boolean;
  onCheckedChange: (next: boolean) => void;
  disabled?: boolean;
  id?: string;
  "aria-label"?: string;
  "data-testid"?: string;
}) {
  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      data-testid={testId}
      disabled={disabled}
      onClick={() => onCheckedChange(!checked)}
      className={cn(
        "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors focus:outline-none focus:ring-2 focus:ring-xblue/40 disabled:opacity-45 disabled:pointer-events-none cursor-pointer",
        checked ? "bg-xblue" : "bg-muted"
      )}
    >
      <span
        className={cn(
          "inline-block h-3.5 w-3.5 rounded-full bg-white shadow-xs transition-transform",
          checked ? "translate-x-4.5" : "translate-x-0.5"
        )}
      />
    </button>
  );
}

export function Textarea({
  className,
  ...props
}: React.TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return (
    <textarea
      className={cn(
        "flex w-full rounded-md border border-border-subtle bg-control-bg px-3 py-2 text-xs placeholder:text-muted-foreground transition-all duration-150 hover:bg-control-hover hover:border-border-hover focus:outline-none focus:bg-card focus:border-xblue focus:ring-2 focus:ring-xblue/25 disabled:opacity-50",
        className
      )}
      {...props}
    />
  );
}

export interface PageHeaderProps {
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  badges?: React.ReactNode;
  actions?: React.ReactNode;
  className?: string;
}

export function PageHeader({
  title,
  subtitle,
  badges,
  actions,
  className,
}: PageHeaderProps) {
  return (
    <div
      className={cn(
        "flex flex-wrap items-center justify-between gap-3 pb-1",
        className
      )}
    >
      <div className="min-w-0 space-y-0.5">
        <div className="flex flex-wrap items-center gap-2.5">
          <h1 className="text-[16px] font-semibold tracking-tight">{title}</h1>
          {badges}
        </div>
        {subtitle && (
          <p className="text-xs text-muted-foreground">{subtitle}</p>
        )}
      </div>
      {actions && (
        <div className="flex flex-wrap items-center gap-2 max-w-full min-w-0">
          {actions}
        </div>
      )}
    </div>
  );
}

export function StatCard({
  label,
  value,
  hint,
  icon,
  className,
}: {
  label: React.ReactNode;
  value: React.ReactNode;
  hint?: React.ReactNode;
  icon?: React.ReactNode;
  className?: string;
}) {
  return (
    <Card className={cn("p-3.5 space-y-1.5", className)}>
      <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
        <span className="truncate">{label}</span>
        {icon && <span className="shrink-0 text-muted-foreground">{icon}</span>}
      </div>
      <div className="text-xl font-semibold font-mono-tech tabular-nums tracking-tight">
        {value}
      </div>
      {hint && <div className="text-[11px] text-muted-foreground">{hint}</div>}
    </Card>
  );
}

export function EmptyState({
  title,
  action,
  className,
}: {
  title: React.ReactNode;
  action?: React.ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "rounded-lg bg-muted/40 py-10 px-4 text-center space-y-3",
        className
      )}
    >
      <div className="text-xs text-muted-foreground">{title}</div>
      {action && <div className="flex justify-center">{action}</div>}
    </div>
  );
}

export interface TabOption<K extends string = string> {
  readonly key: K;
  readonly label: React.ReactNode;
  readonly icon?: React.ReactNode;
  readonly count?: number;
  readonly disabled?: boolean;
  readonly testId?: string;
}

export function Tabs<K extends string>({
  items,
  value,
  onChange,
  compact = false,
  className,
}: {
  items: readonly TabOption<K>[];
  value: K;
  onChange: (next: K) => void;
  compact?: boolean;
  className?: string;
}) {
  return (
    <div
      role="tablist"
      className={cn(
        "flex items-center border-b border-border-subtle overflow-x-auto",
        compact ? "gap-0.5" : "gap-1",
        className
      )}
    >
      {items.map((item) => {
        const active = item.key === value;
        return (
          <button
            key={item.key}
            type="button"
            role="tab"
            aria-selected={active}
            disabled={item.disabled}
            data-testid={item.testId}
            onClick={() => onChange(item.key)}
            className={cn(
              "inline-flex items-center rounded-t-md border-b-2 font-medium whitespace-nowrap shrink-0 transition-all duration-150 disabled:opacity-40 disabled:pointer-events-none cursor-pointer -mb-px [&_svg]:transition-colors",
              compact
                ? "gap-1 px-1.5 py-1.5 text-[11px]"
                : "gap-1.5 px-2.5 py-2 text-xs",
              active
                ? "border-xblue text-xblue font-semibold"
                : "border-transparent text-muted-foreground hover:text-foreground hover:bg-nav-hover-bg hover:border-border-hover hover:[&_svg]:text-xblue"
            )}
          >
            {item.icon}
            <span>{item.label}</span>
            {typeof item.count === "number" && (
              <span
                className={cn(
                  "rounded px-1.5 py-0.2 text-[10px] font-mono-tech tabular-nums",
                  active
                    ? "bg-xblue-soft text-xblue"
                    : "bg-muted text-muted-foreground"
                )}
              >
                {item.count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

export function SegmentedControl<K extends string>({
  items,
  value,
  onChange,
  className,
}: {
  items: readonly TabOption<K>[];
  value: K;
  onChange: (next: K) => void;
  className?: string;
}) {
  return (
    <div
      role="tablist"
      className={cn(
        "inline-flex h-8 max-w-full overflow-x-auto items-center gap-0.5 rounded-lg border border-border-subtle bg-muted/85 p-0.5",
        className
      )}
    >
      {items.map((item) => {
        const active = item.key === value;
        return (
          <button
            key={item.key}
            type="button"
            role="tab"
            aria-selected={active}
            disabled={item.disabled}
            data-testid={item.testId}
            onClick={() => onChange(item.key)}
            className={cn(
              "inline-flex h-full items-center gap-1.5 rounded-md px-2.5 text-xs whitespace-nowrap shrink-0 transition-all duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] disabled:opacity-40 cursor-pointer [&_svg]:transition-colors",
              active
                ? "bg-card text-foreground font-semibold shadow-[0_1px_2px_rgba(15,23,42,0.08)] dark:bg-control-hover [&_svg]:text-xblue"
                : "font-medium text-muted-foreground hover:text-foreground hover:bg-nav-hover-bg hover:[&_svg]:text-xblue active:scale-[0.97]"
            )}
          >
            {item.icon}
            <span>{item.label}</span>
            {typeof item.count === "number" && (
              <span className="text-[10px] font-mono-tech tabular-nums opacity-85">
                {item.count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

export function Pagination({
  page,
  pageSize,
  total,
  onPageChange,
  className,
}: {
  page: number;
  pageSize: number;
  total: number;
  onPageChange: (nextPage: number) => void;
  className?: string;
}) {
  const { tx, fmtNum } = useI18n();
  const totalPages = Math.max(1, Math.ceil(total / Math.max(1, pageSize)));
  if (total <= pageSize) return null;
  return (
    <div
      className={cn(
        "flex items-center justify-between gap-2 pt-2 text-xs text-muted-foreground",
        className
      )}
    >
      <span>
        {tx(
          `共 ${fmtNum(total, 0)} 条 · 第 ${page} / ${totalPages} 页`,
          `${fmtNum(total, 0)} items · Page ${page} of ${totalPages}`
        )}
      </span>
      <div className="flex items-center gap-1">
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={page <= 1}
          onClick={() => onPageChange(page - 1)}
        >
          <ChevronLeft className="h-3.5 w-3.5" />
          {tx("上一页", "Prev")}
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={page >= totalPages}
          onClick={() => onPageChange(page + 1)}
        >
          {tx("下一页", "Next")}
          <ChevronRight className="h-3.5 w-3.5" />
        </Button>
      </div>
    </div>
  );
}

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "textarea:not([disabled])",
  'input:not([disabled]):not([type="hidden"])',
  "select:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(",");

let overlayScrollLockCount = 0;
let savedBodyOverflow = "";
const activeOverlayStack: symbol[] = [];

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => {
      if (el.getAttribute("aria-hidden") === "true") return false;
      const style = window.getComputedStyle(el);
      return style.visibility !== "hidden" && style.display !== "none";
    }
  );
}

function useOverlayEscapeAndLock(
  open: boolean,
  onClose: () => void,
  containerRef: React.RefObject<HTMLElement | null>
): void {
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open || typeof document === "undefined") return;

    const token = Symbol("overlay");
    activeOverlayStack.push(token);

    if (overlayScrollLockCount === 0) {
      savedBodyOverflow = document.body.style.overflow;
      document.body.style.overflow = "hidden";
    }
    overlayScrollLockCount += 1;

    const previousFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const rafId = window.requestAnimationFrame(() => {
      const container = containerRef.current;
      if (!container) return;
      const active = document.activeElement;
      if (active instanceof Node && container.contains(active)) return;
      const focusables = getFocusableElements(container);
      const firstTarget = focusables[0] ?? container;
      try {
        firstTarget.focus({ preventScroll: true });
      } catch {
        // Ignore focus errors in headless or detached contexts
      }
    });

    const onKey = (ev: KeyboardEvent) => {
      if (activeOverlayStack[activeOverlayStack.length - 1] !== token) return;
      if (ev.key === "Escape") {
        ev.stopPropagation();
        onCloseRef.current();
        return;
      }
      if (ev.key === "Tab") {
        const container = containerRef.current;
        if (!container) return;
        const focusables = getFocusableElements(container);
        if (focusables.length === 0) {
          ev.preventDefault();
          container.focus({ preventScroll: true });
          return;
        }
        const first = focusables[0]!;
        const last = focusables[focusables.length - 1]!;
        const active = document.activeElement;
        if (ev.shiftKey) {
          if (active === first || !(active instanceof Node) || !container.contains(active)) {
            ev.preventDefault();
            last.focus({ preventScroll: true });
          }
        } else if (active === last || !(active instanceof Node) || !container.contains(active)) {
          ev.preventDefault();
          first.focus({ preventScroll: true });
        }
      }
    };

    window.addEventListener("keydown", onKey);
    return () => {
      window.cancelAnimationFrame(rafId);
      window.removeEventListener("keydown", onKey);
      const stackIdx = activeOverlayStack.lastIndexOf(token);
      if (stackIdx !== -1) {
        activeOverlayStack.splice(stackIdx, 1);
      }
      overlayScrollLockCount = Math.max(0, overlayScrollLockCount - 1);
      if (overlayScrollLockCount === 0) {
        document.body.style.overflow = savedBodyOverflow;
      }
      if (previousFocused && previousFocused.isConnected) {
        window.requestAnimationFrame(() => {
          try {
            if (previousFocused.isConnected) {
              previousFocused.focus({ preventScroll: true });
            }
          } catch {
            // Ignore focus restoration errors
          }
        });
      }
    };
  }, [open, containerRef]);
}

export function Modal({
  open,
  onClose,
  title,
  footer,
  children,
  maxWidthClass = "max-w-lg",
  testId,
  closeTestId,
}: {
  open: boolean;
  onClose: () => void;
  title: React.ReactNode;
  footer?: React.ReactNode;
  children: React.ReactNode;
  maxWidthClass?: string;
  testId?: string;
  closeTestId?: string;
}) {
  const { tx } = useI18n();
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement | null>(null);
  useOverlayEscapeAndLock(open, onClose, panelRef);
  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-testid={testId}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-[1px] p-4"
    >
      <div
        ref={panelRef}
        tabIndex={-1}
        className={cn(
          "w-full max-h-[88vh] rounded-xl border border-border bg-card text-card-foreground shadow-xl dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.055)] flex flex-col overflow-hidden outline-none",
          maxWidthClass
        )}
      >
        <div className="flex items-center justify-between gap-3 border-b border-border-subtle px-4 py-3 shrink-0">
          <div
            id={titleId}
            className="text-sm font-semibold flex items-center gap-2 min-w-0 truncate"
          >
            {title}
          </div>
          <Tooltip content={tx("关闭", "Close")} side="bottom">
            <IconButton
              size="sm"
              onClick={onClose}
              data-testid={closeTestId}
              aria-label={tx("关闭", "Close")}
            >
              <X className="h-4 w-4" />
            </IconButton>
          </Tooltip>
        </div>
        <div className="flex-1 overflow-y-auto p-4 space-y-3 text-xs">
          {children}
        </div>
        {footer && (
          <div className="flex items-center justify-end gap-2 border-t border-border-subtle px-4 py-3 bg-muted/25 shrink-0">
            {footer}
          </div>
        )}
      </div>
    </div>,
    document.body
  );
}

export function Drawer({
  open,
  onClose,
  title,
  footer,
  children,
  widthClass = "max-w-xl",
  side = "right",
  testId,
  closeTestId,
  closeAriaLabel,
}: {
  open: boolean;
  onClose: () => void;
  title: React.ReactNode;
  footer?: React.ReactNode;
  children: React.ReactNode;
  widthClass?: string;
  side?: "left" | "right";
  testId?: string;
  closeTestId?: string;
  closeAriaLabel?: string;
}) {
  const { tx } = useI18n();
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement | null>(null);
  useOverlayEscapeAndLock(open, onClose, panelRef);
  if (!open || typeof document === "undefined") return null;
  const closeLabel = closeAriaLabel ?? tx("关闭", "Close");

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-testid={testId}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      className={cn(
        "fixed inset-0 z-50 flex bg-black/45 backdrop-blur-[1px]",
        side === "left" ? "justify-start" : "justify-end"
      )}
    >
      <div
        ref={panelRef}
        tabIndex={-1}
        className={cn(
          "w-full h-full bg-card text-card-foreground flex flex-col shadow-2xl outline-none",
          side === "left"
            ? "border-r border-border-subtle"
            : "border-l border-border-subtle",
          widthClass
        )}
      >
        <div className="flex items-center justify-between gap-3 border-b border-border-subtle px-4 py-3 shrink-0">
          <div
            id={titleId}
            className="text-sm font-semibold flex items-center gap-2 min-w-0 truncate"
          >
            {title}
          </div>
          <Tooltip content={closeLabel} side="bottom">
            <IconButton
              size="sm"
              onClick={onClose}
              data-testid={closeTestId}
              aria-label={closeLabel}
            >
              <X className="h-4 w-4" />
            </IconButton>
          </Tooltip>
        </div>
        <div className="flex-1 overflow-y-auto p-4 space-y-3 text-xs">
          {children}
        </div>
        {footer && (
          <div className="flex items-center justify-end gap-2 border-t border-border-subtle px-4 py-3 bg-muted/25 shrink-0">
            {footer}
          </div>
        )}
      </div>
    </div>,
    document.body
  );
}

export interface PopoverProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  trigger: React.ReactNode;
  children: React.ReactNode;
  align?: "left" | "right";
  className?: string;
  contentClassName?: string;
  contentTestId?: string;
}

export function Popover({
  open,
  onOpenChange,
  trigger,
  children,
  align = "right",
  className,
  contentClassName,
  contentTestId,
}: PopoverProps) {
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (ev: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node)) {
        onOpenChange(false);
      }
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.stopPropagation();
        onOpenChange(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, onOpenChange]);

  return (
    <div ref={rootRef} className={cn("relative inline-flex", className)}>
      {trigger}
      {open && (
        <div
          data-testid={contentTestId}
          className={cn(
            "absolute top-full mt-1.5 z-50 max-w-[calc(100vw-1.5rem)] rounded-lg border border-border bg-card text-card-foreground shadow-xl",
            align === "right" ? "right-0" : "left-0",
            contentClassName
          )}
        >
          {children}
        </div>
      )}
    </div>
  );
}

export function ConfirmDialog({
  open,
  onClose,
  onConfirm,
  title,
  description,
  confirmLabel,
  danger = true,
  loading = false,
}: {
  open: boolean;
  onClose: () => void;
  onConfirm: () => void;
  title: React.ReactNode;
  description: React.ReactNode;
  confirmLabel?: React.ReactNode;
  danger?: boolean;
  loading?: boolean;
}) {
  const { tx } = useI18n();
  return (
    <Modal
      open={open}
      onClose={onClose}
      maxWidthClass="max-w-md"
      title={
        <>
          <AlertTriangle
            className={cn(
              "h-4 w-4 shrink-0",
              danger ? "text-[var(--status-err-fg)]" : "text-[var(--status-warn-fg)]"
            )}
          />
          <span>{title}</span>
        </>
      }
      footer={
        <>
          <Button
            variant="outline"
            type="button"
            onClick={onClose}
            disabled={loading}
          >
            {tx("取消", "Cancel")}
          </Button>
          <Button
            variant={danger ? "danger" : "primary"}
            type="button"
            onClick={onConfirm}
            disabled={loading}
          >
            {confirmLabel ??
              (danger ? tx("删除", "Delete") : tx("确定", "Confirm"))}
          </Button>
        </>
      }
    >
      <p className="text-muted-foreground leading-relaxed">{description}</p>
    </Modal>
  );
}
