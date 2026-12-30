import {
  Download,
  GripVertical,
  Pencil,
  RefreshCw,
  Sparkles,
  Trash2,
} from "lucide-react";
import { useI18n } from "@/i18n";
import type {
  DrillPathItem,
  WidgetDataResponse,
  WidgetRecord,
} from "@/lib/api/xblueview";
import { usePrincipal } from "@/lib/permissions";
import { Badge, IconButton, Tooltip } from "@/components/ui/primitives";
import { DrillBreadcrumb } from "./DrillBreadcrumb";
import {
  getWidgetKindLabel,
  type KnownNodeSummary,
  type SelectedNodeContext,
} from "./utils";
import { WidgetRenderer } from "./widgets/WidgetRenderer";

export interface WidgetFrameProps {
  widget: WidgetRecord;
  data: WidgetDataResponse | null;
  loading?: boolean;
  error?: string | null;
  isEditing?: boolean;
  isFocused?: boolean;
  isDark?: boolean;
  isScreen?: boolean;
  readOnly?: boolean;
  drillPath: DrillPathItem[];
  selectedNodeId?: string | null;
  filterValues?: Record<string, unknown>;
  knownNodes?: Readonly<Record<string, KnownNodeSummary>>;
  onRefresh: (widgetId: string) => void;
  onEdit?: (widget: WidgetRecord) => void;
  onFocus?: (widgetId: string) => void;
  onDelete?: (widgetId: string) => void;
  onExportWidget?: (widget: WidgetRecord) => void;
  onDrill?: (
    widgetId: string,
    field: string,
    value: unknown,
    rowObj?: Record<string, unknown>
  ) => void;
  onPopDrill?: (widgetId: string, level: number) => void;
  onCrossFilter?: (filterKey: string, value: unknown) => void;
  onSelectNode?: (node: SelectedNodeContext) => void;
  onActionSuccess?: () => void;
}

export function WidgetFrame({
  widget,
  data,
  loading = false,
  error = null,
  isEditing = false,
  isFocused = false,
  isDark = false,
  isScreen = false,
  readOnly = false,
  drillPath,
  selectedNodeId,
  filterValues,
  knownNodes,
  onRefresh,
  onEdit,
  onFocus,
  onDelete,
  onExportWidget,
  onDrill,
  onPopDrill,
  onCrossFilter,
  onSelectNode,
  onActionSuccess,
}: WidgetFrameProps) {
  const { isZh, tx, tEnum } = useI18n();
  const { can } = usePrincipal();
  const canExport = can("EXPORT_DATA");
  const canEdit = can("VIEW_EDIT");

  const isActionWidget =
    widget.widget_kind === "ACTION_BUTTON" ||
    widget.widget_kind === "ACTION_FORM";

  return (
    <div
      className={`h-full w-full flex flex-col rounded-md border overflow-hidden ${
        isScreen
          ? "border-zinc-800 bg-zinc-950/90 text-zinc-100"
          : isEditing && isFocused
            ? "border-xblue ring-2 ring-xblue/40 bg-card text-card-foreground"
            : "border-border bg-card text-card-foreground"
      }`}
      data-testid={`widget-frame-${widget.id}`}
      data-widget-kind={widget.widget_kind}
    >
      {/* Header (entire bar acts as drag handle in edit mode) */}
      <div
        className={`px-3 py-1.5 border-b flex items-center justify-between gap-2 shrink-0 ${
          isScreen
            ? "border-zinc-800 bg-zinc-900/60"
            : "border-border bg-muted/20"
        } ${
          isEditing
            ? "widget-drag-handle cursor-grab active:cursor-grabbing select-none"
            : ""
        }`}
      >
        <div className="flex items-center gap-1.5 min-w-0">
          {isEditing && (
            <span
              className="text-muted-foreground shrink-0"
              aria-hidden="true"
            >
              <GripVertical className="h-3.5 w-3.5" />
            </span>
          )}
          <h4 className="text-xs font-semibold truncate">
            {widget.title || getWidgetKindLabel(widget.widget_kind, isZh)}
          </h4>
          {isEditing && (
            <Badge
              variant="outline"
              className="hidden 2xl:inline-flex text-[10px]"
            >
              {getWidgetKindLabel(widget.widget_kind, isZh)}
            </Badge>
          )}
        </div>

        <div
          className="flex items-center gap-0.5 shrink-0"
          onMouseDown={(e) => e.stopPropagation()}
          onPointerDown={(e) => e.stopPropagation()}
        >
          {!isScreen && !isEditing && (
            <span className="text-[10px] font-mono-tech text-muted-foreground hidden sm:inline mr-1">
              {tEnum(widget.refresh_mode)}
            </span>
          )}
          {!isEditing &&
            !readOnly &&
            !isScreen &&
            !isActionWidget &&
            canExport &&
            onExportWidget && (
              <Tooltip content={tx("导出", "Export")} side="bottom">
                <IconButton
                  size="xs"
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => onExportWidget(widget)}
                  className="text-muted-foreground hover:text-xblue"
                  aria-label={tx("导出", "Export")}
                  data-testid={`export-widget-${widget.id}`}
                >
                  <Download className="h-3.5 w-3.5" />
                </IconButton>
              </Tooltip>
            )}
          {!readOnly && (
            <Tooltip content={tx("刷新", "Refresh")} side="bottom">
              <IconButton
                size="xs"
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => onRefresh(widget.id)}
                className="text-muted-foreground hover:text-foreground"
                aria-label={tx("刷新", "Refresh")}
                data-testid={`refresh-widget-${widget.id}`}
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${
                    loading ? "animate-spin text-xblue" : ""
                  }`}
                />
              </IconButton>
            </Tooltip>
          )}
          {isEditing && canEdit && onFocus && (
            <Tooltip content={tx("聚焦改稿", "Focus for AI Patch")} side="bottom">
              <IconButton
                size="xs"
                active={isFocused}
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => onFocus(widget.id)}
                aria-label={tx("聚焦改稿", "Focus for AI Patch")}
                data-testid={`focus-copilot-widget-${widget.id}`}
              >
                <Sparkles className="h-3.5 w-3.5" />
              </IconButton>
            </Tooltip>
          )}
          {isEditing && canEdit && onEdit && (
            <Tooltip content={tx("编辑", "Edit")} side="bottom">
              <IconButton
                size="xs"
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => onEdit(widget)}
                className="text-muted-foreground hover:text-xblue"
                aria-label={tx("编辑", "Edit")}
                data-testid={`edit-widget-${widget.id}`}
              >
                <Pencil className="h-3.5 w-3.5" />
              </IconButton>
            </Tooltip>
          )}
          {isEditing && canEdit && onDelete && (
            <Tooltip content={tx("删除", "Delete")} side="bottom">
              <IconButton
                size="xs"
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => onDelete(widget.id)}
                className="text-muted-foreground hover:text-[var(--status-err-fg)] hover:bg-[var(--status-err-bg)]"
                aria-label={tx("删除", "Delete")}
                data-testid={`delete-widget-${widget.id}`}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </IconButton>
            </Tooltip>
          )}
        </div>
      </div>

      {/* Drill Breadcrumb */}
      {drillPath.length > 0 && onPopDrill && (
        <div className="px-3 py-1.5 border-b border-border/60 bg-muted/10 shrink-0">
          <DrillBreadcrumb
            drillPath={drillPath}
            onPopToLevel={(lvl) => onPopDrill(widget.id, lvl)}
          />
        </div>
      )}

      {/* Body */}
      <div
        className={`flex-1 min-h-0 overflow-y-auto relative ${
          widget.widget_kind === "MARKDOWN_NOTE" ? "px-3 py-1.5" : "p-2.5"
        }`}
      >
        {error ? (
          <div className="h-full flex items-center justify-center text-xs text-muted-foreground text-center px-2">
            {tx(`加载失败: ${error}`, `Load error: ${error}`)}
          </div>
        ) : loading && !data ? (
          <div className="h-full flex items-center justify-center text-xs text-muted-foreground">
            {tx("加载中…", "Loading…")}
          </div>
        ) : (
          <WidgetRenderer
            widget={widget}
            data={data}
            isDark={isDark || isScreen}
            isEditing={isEditing}
            readOnly={readOnly}
            selectedNodeId={selectedNodeId}
            filterValues={filterValues}
            knownNodes={knownNodes}
            onDrill={onDrill}
            onCrossFilter={onCrossFilter}
            onSelectNode={onSelectNode}
            onActionSuccess={onActionSuccess}
          />
        )}
      </div>
    </div>
  );
}
