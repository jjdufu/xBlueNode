import { useMemo, useState } from "react";
import {
  Filter,
  Focus,
  GitFork,
  Layers,
  LayoutGrid,
  Minimize2,
  Pause,
  Play,
  Search,
  SlidersHorizontal,
} from "lucide-react";
import { useI18n } from "@/i18n";
import type { BlueNode, NodeSearchHit, SubgraphInfo } from "@/lib/api/xblue";
import type { ConnectedComponentSummary } from "@/components/xbluegraph/graphLayout";
import {
  ActionChip,
  Badge,
  Button,
  Card,
  Input,
  Popover,
  SegmentedControl,
  Select,
  type SelectOptionItem,
} from "@/components/ui/primitives";
import {
  translateNodeTypeLabel,
  type GraphColorMode,
  type GraphLayoutMode,
} from "./SigmaCanvas";

export interface GraphToolbarProps {
  searchQuery: string;
  onSearchQueryChange: (val: string) => void;
  onSearchSubmit: (e: React.FormEvent) => void;
  searching: boolean;
  searchOpen: boolean;
  onCloseSearch: () => void;
  searchHits: NodeSearchHit[];
  onPickSearchHit: (hit: NodeSearchHit) => void;
  typeFilter: string;
  onTypeFilterChange: (val: string) => void;
  distinctTypes: string[];
  subgraph?: string;
  subgraphs?: readonly SubgraphInfo[];
  onSubgraphChange?: (nextSubgraph: string) => void;
  patternOpen?: boolean;
  onTogglePattern?: () => void;
  colorMode: GraphColorMode;
  onColorModeChange: (mode: GraphColorMode) => void;
  colorMetricKey: string;
  onColorMetricKeyChange: (key: string) => void;
  availableMetrics: string[];
  fa2Running: boolean;
  onToggleFa2: () => void;
  layoutMode?: GraphLayoutMode;
  onLayoutModeChange?: (mode: GraphLayoutMode) => void;
  foldLeaves?: boolean;
  onToggleFoldLeaves?: () => void;
  foldedLeafCount?: number;
  components?: readonly ConnectedComponentSummary[];
  selectedComponentId?: string;
  onSelectComponentId?: (id: string) => void;
  visibleNodes: BlueNode[];
  visibleEdgeCount: number;
  selectedNodeId: string | null;
  expanding: boolean;
  onSelectNode: (nodeId: string) => void;
  onExpandNode: (nodeId: string) => void;
  hideColorModeControls?: boolean;
}

export function GraphToolbar({
  searchQuery,
  onSearchQueryChange,
  onSearchSubmit,
  searching,
  searchOpen,
  onCloseSearch,
  searchHits,
  onPickSearchHit,
  typeFilter,
  onTypeFilterChange,
  subgraph,
  subgraphs = [],
  onSubgraphChange,
  patternOpen = false,
  onTogglePattern,
  colorMode,
  onColorModeChange,
  colorMetricKey,
  onColorMetricKeyChange,
  availableMetrics,
  fa2Running,
  onToggleFa2,
  layoutMode,
  onLayoutModeChange,
  foldLeaves,
  onToggleFoldLeaves,
  foldedLeafCount = 0,
  components = [],
  selectedComponentId = "",
  onSelectComponentId,
  hideColorModeControls = false,
}: GraphToolbarProps) {
  const { isZh, tx } = useI18n();
  const [viewMenuOpen, setViewMenuOpen] = useState(false);

  const subgraphOptions = useMemo<SelectOptionItem[]>(() => {
    const items: SelectOptionItem[] = [
      { value: "main", label: "main", text: "main" },
    ];
    for (const sg of subgraphs) {
      if (sg.slug && sg.slug !== "main") {
        items.push({
          value: sg.slug,
          label: sg.slug,
          text: `${sg.slug} ${sg.display_name}`,
        });
      }
    }
    return items;
  }, [subgraphs]);

  const hasCustomViewSettings = colorMode !== "TYPE" || fa2Running;

  return (
    <Card className="shrink-0 px-2.5 py-1.5 space-y-1.5" data-testid="graph-toolbar">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <form
          onSubmit={onSearchSubmit}
          className="flex flex-wrap items-center gap-1.5 min-w-0"
        >
          {onSubgraphChange && subgraph && subgraphOptions.length > 1 && (
            <Select
              value={subgraph}
              onChange={(e) => onSubgraphChange(e.target.value)}
              options={subgraphOptions}
              aria-label={tx("子图", "Subgraph")}
              className="w-28 font-mono-tech text-xs"
              data-testid="pattern-subgraph-select"
            />
          )}

          <div className="relative w-44 sm:w-52">
            <Input
              value={searchQuery}
              onChange={(e) => onSearchQueryChange(e.target.value)}
              placeholder={tx("搜索节点或主键", "Search node or key")}
              className="pr-8"
              data-testid="graph-search-input"
            />
            <button
              type="submit"
              disabled={searching}
              aria-label={tx("检索", "Search")}
              title={tx("检索", "Search")}
              data-testid="graph-search-btn"
              className="absolute right-1 top-1/2 -translate-y-1/2 inline-flex h-6 w-6 items-center justify-center rounded-md text-muted-foreground hover:text-foreground hover:bg-hover-bg transition-colors cursor-pointer disabled:opacity-40"
            >
              <Search className="h-3.5 w-3.5" />
            </button>
          </div>

          {onSelectComponentId && components.length > 1 && (
            <Select
              value={selectedComponentId}
              onChange={(e) => onSelectComponentId(e.target.value)}
              className="w-40"
              data-testid="graph-component-filter"
            >
              <option value="">
                {tx(
                  `全部连通簇 (${components.length})`,
                  `All Clusters (${components.length})`
                )}
              </option>
              {components.map((comp, idx) => (
                <option key={comp.id} value={comp.id}>
                  {tx(
                    `簇 #${idx + 1} · ${comp.hubTitle} (${comp.size})`,
                    `#${idx + 1} · ${comp.hubTitle} (${comp.size})`
                  )}
                </option>
              ))}
            </Select>
          )}

          {typeFilter && (
            <ActionChip
              active
              onClick={() => onTypeFilterChange("")}
              title={tx("清除类型筛选", "Clear type filter")}
            >
              <span>{translateNodeTypeLabel(typeFilter, isZh)}</span>
              <span aria-hidden="true">×</span>
            </ActionChip>
          )}
        </form>

        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          {layoutMode && onLayoutModeChange && (
            <SegmentedControl<GraphLayoutMode>
              value={layoutMode}
              onChange={onLayoutModeChange}
              items={[
                {
                  key: "CLUSTER",
                  label: tx("分簇", "Cluster"),
                  icon: <LayoutGrid className="h-3 w-3" />,
                  testId: "graph-layout-cluster",
                },
                {
                  key: "HIERARCHY",
                  label: tx("分层", "Flow"),
                  icon: <GitFork className="h-3 w-3" />,
                  testId: "graph-layout-hierarchy",
                },
                {
                  key: "EGO",
                  label: tx("聚焦", "Focus"),
                  icon: <Focus className="h-3 w-3" />,
                  testId: "graph-layout-ego",
                },
              ]}
            />
          )}

          {onToggleFoldLeaves && (
            <Button
              type="button"
              size="md"
              variant="outline"
              active={Boolean(foldLeaves)}
              onClick={onToggleFoldLeaves}
              data-testid="graph-fold-leaves-toggle"
              title={tx(
                "折叠同节点下高频同类叶节点",
                "Collapse high-fanout leaf nodes"
              )}
            >
              {foldLeaves ? (
                <Minimize2 className="h-3.5 w-3.5" />
              ) : (
                <Layers className="h-3.5 w-3.5" />
              )}
              <span>
                {foldLeaves && foldedLeafCount > 0
                  ? tx(`已折叠 ${foldedLeafCount}`, `Folded ${foldedLeafCount}`)
                  : foldLeaves
                    ? tx("自动折叠", "Auto Fold")
                    : tx("已展开", "Expanded")}
              </span>
            </Button>
          )}

          {onTogglePattern && (
            <Button
              type="button"
              size="md"
              variant="outline"
              active={patternOpen}
              onClick={onTogglePattern}
              data-testid="graph-pattern-toggle"
            >
              <Filter className="h-3.5 w-3.5" />
              <span>{tx("模式筛选", "Pattern")}</span>
            </Button>
          )}

          {hideColorModeControls ? (
            <Button
              type="button"
              size="md"
              variant="outline"
              active={fa2Running}
              onClick={onToggleFa2}
              data-testid="graph-fa2-toggle"
            >
              {fa2Running ? (
                <Pause className="h-3.5 w-3.5" />
              ) : (
                <Play className="h-3.5 w-3.5" />
              )}
              {fa2Running
                ? tx("暂停布局", "Pause")
                : tx("力导布局", "Force Layout")}
            </Button>
          ) : (
            <Popover
              open={viewMenuOpen}
              onOpenChange={setViewMenuOpen}
              align="right"
              contentClassName="w-60 p-2.5 space-y-2.5"
              contentTestId="graph-view-settings-menu"
              trigger={
                <Button
                  type="button"
                  size="md"
                  variant="outline"
                  active={viewMenuOpen || hasCustomViewSettings}
                  onClick={() => setViewMenuOpen((v) => !v)}
                  data-testid="graph-view-settings-btn"
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" />
                  <span>{tx("视图", "View")}</span>
                </Button>
              }
            >
              <div className="space-y-1">
                <div className="text-[11px] font-medium text-muted-foreground">
                  {tx("着色方式", "Color Mode")}
                </div>
                <Select
                  value={colorMode}
                  onChange={(e) =>
                    onColorModeChange(e.target.value as GraphColorMode)
                  }
                  className="w-full"
                  data-testid="graph-color-mode"
                >
                  <option value="TYPE">{tx("按类型着色", "By Type")}</option>
                  <option value="METRIC">{tx("按指标着色", "By Metric")}</option>
                  <option value="ALGO">{tx("按算法结果", "By Algorithm")}</option>
                </Select>
              </div>

              {colorMode === "METRIC" && (
                <div className="space-y-1">
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {tx("热度指标", "Metric")}
                  </div>
                  <Select
                    value={colorMetricKey}
                    onChange={(e) => onColorMetricKeyChange(e.target.value)}
                    className="w-full font-mono-tech"
                  >
                    {availableMetrics.length === 0 ? (
                      <option value="">{tx("无可用指标", "No Metrics")}</option>
                    ) : (
                      availableMetrics.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))
                    )}
                  </Select>
                </div>
              )}

              <div className="pt-1 border-t border-border flex items-center justify-between gap-2">
                <span className="text-[11px] text-muted-foreground">
                  {tx("物理力导微调", "Force Simulation")}
                </span>
                <Button
                  type="button"
                  size="sm"
                  variant={fa2Running ? "primary" : "outline"}
                  onClick={onToggleFa2}
                  data-testid="graph-fa2-toggle"
                >
                  {fa2Running ? (
                    <Pause className="h-3 w-3" />
                  ) : (
                    <Play className="h-3 w-3" />
                  )}
                  {fa2Running
                    ? tx("暂停", "Pause")
                    : tx("启动", "Run")}
                </Button>
              </div>
            </Popover>
          )}
        </div>
      </div>

      {/* Hybrid Search Dropdown Results */}
      {searchOpen && (
        <div
          className="rounded border border-border bg-background p-2 space-y-1.5"
          data-testid="graph-search-results"
        >
          <div className="flex items-center justify-between text-[11px] text-muted-foreground">
            <span>
              {tx("检索命中节点", "Search Hits")} ({searchHits.length})
            </span>
            <button
              type="button"
              onClick={onCloseSearch}
              className="hover:text-foreground cursor-pointer"
            >
              {tx("收起", "Hide")}
            </button>
          </div>
          {searchHits.length === 0 ? (
            <div className="text-xs text-muted-foreground py-1">
              {tx("未命中匹配节点", "No matching nodes")}
            </div>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {searchHits.map((hit) => (
                <button
                  key={hit.id}
                  type="button"
                  onClick={() => onPickSearchHit(hit)}
                  data-testid={`search-hit-${hit.node_key}`}
                  className="rounded-md border border-border px-2.5 py-1 text-xs flex items-center gap-1.5 hover:border-xblue hover:bg-xblue-soft transition-colors cursor-pointer"
                >
                  <span className="font-medium">{hit.title}</span>
                  <span className="font-mono-tech text-[11px] text-muted-foreground">
                    ({hit.node_key})
                  </span>
                  <Badge variant="xblue">
                    {translateNodeTypeLabel(hit.type_name, isZh)}
                  </Badge>
                </button>
              ))}
            </div>
          )}
        </div>
      )}
    </Card>
  );
}
