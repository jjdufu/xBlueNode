import { useMemo, useState } from "react";
import {
  Bot,
  Calculator,
  Code2,
  Cpu,
  Database,
  GitBranch,
  GitFork,
  Globe,
  Layers,
  Network,
  Plus,
  Search,
  Send,
  Sparkles,
  Target,
  TrendingUp,
  UserCheck,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { SCIENCE_FLOW_OPERATORS } from "@/i18n/v7SimFlow";
import { usePrincipal } from "@/lib/permissions";
import type { FlowOperator } from "@/lib/api/enums";
import {
  FALLBACK_OPERATOR_SPECS,
  type OperatorSpecDto,
} from "@/lib/api/axflow";
import { Badge, Input, StatText } from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export const OPERATOR_I18N: Readonly<
  Record<
    FlowOperator,
    {
      readonly zh: string;
      readonly en: string;
      readonly descZh: string;
      readonly descEn: string;
    }
  >
> = {
  SOURCE_INGEST: {
    zh: "数据源同步",
    en: "Source Sync",
    descZh: "触发数据集同步并等待快照落湖",
    descEn: "Trigger dataset ingestion into lakehouse snapshot",
  },
  SQL_TRANSFORM: {
    zh: "SQL 变换",
    en: "SQL Transform",
    descZh: "在受保护 DuckDB 沙箱执行只读变换或核验查询",
    descEn: "Execute guarded DuckDB transform or quality query",
  },
  LLM_EXTRACT: {
    zh: "大模型抽取",
    en: "LLM Extract",
    descZh: "按结构化 Schema 从非结构化文本抽取字段",
    descEn: "Extract structured fields from text via LLM schema",
  },
  XBLUE_MAP: {
    zh: "图谱节点映射",
    en: "Graph Mapping",
    descZh: "将湖表数据按业务模型映射规则物化为节点与关系",
    descEn: "Materialize lake tables into nodes and links via model mappings",
  },
  AGG_TRIGGER: {
    zh: "动态指标重算",
    en: "Aggregate Rollup",
    descZh: "按拓扑序重算指定节点类型的跨边聚合与派生指标",
    descEn: "Recompute cross-edge rollups and derived node metrics",
  },
  CAUSAL_SIM: {
    zh: "因果沙盘推演",
    en: "Causal Simulation",
    descZh: "在推演沙盘运行反事实干预并输出受影响节点",
    descEn: "Run counterfactual simulation and output top impacts",
  },
  HUMAN_APPROVAL: {
    zh: "人工审批门禁",
    en: "Human Approval",
    descZh: "挂起当前分支等待指定角色或人员审批裁决",
    descEn: "Pause branch execution until assigned reviewer decides",
  },
  ACTION_EMIT: {
    zh: "业务动作回写",
    en: "Action Writeback",
    descZh: "向图谱指标或外部系统幂等下发回写动作",
    descEn: "Emit idempotent metric writebacks or operational actions",
  },
  HTTP_CALL: {
    zh: "HTTP 外部调用",
    en: "HTTP Request",
    descZh: "调用受 SSRF 守卫保护的外部业务 REST 接口",
    descEn: "Invoke SSRF-guarded external HTTP endpoint",
  },
  AGENT_TASK: {
    zh: "智能体协同任务",
    en: "Agent Task",
    descZh: "委派已配置的领域智能体执行分析推理任务",
    descEn: "Delegate domain analysis task to configured AI agent",
  },
  TABULAR_SCORE: {
    zh: "截面时序评分",
    en: "Tabular Scoring",
    descZh: "执行横截面双栏评分卡、状态分类或隔离带树排序",
    descEn: "Run cross-sectional scorecard, regime classifier, or purged ranker",
  },
  PANEL_REPLAY: {
    zh: "面板分槽回放",
    en: "Panel Replay",
    descZh: "对多实体时序面板执行受约束分槽轨迹回放",
    descEn: "Execute constrained multi-slot trajectory replay over temporal panels",
  },
  OPTIMIZE_SOLVE: {
    zh: "方案寻优",
    en: "Optimize",
    descZh: "在红线约束下反求最优干预动作并经前向推演复核",
    descEn: "Solve optimal interventions under redline constraints with forward verification",
  },
  CAUSAL_RCA: {
    zh: "根因定位",
    en: "Root Cause",
    descZh: "基于因果拓扑定位异常上游核心致因与归因占比",
    descEn: "Attribute anomalies and distribution shifts across causal DAG nodes",
  },
  ENTITY_RESOLVE: {
    zh: "实体对齐",
    en: "Entity Match",
    descZh: "按概率记录链接生成跨源实体合并与桥接候选",
    descEn: "Identify cross-source duplicate entities via probabilistic linkage",
  },
  FORECAST_SERIES: {
    zh: "时序预测",
    en: "Forecast",
    descZh: "运行带共形置信区间与层级协调的时间序列预测",
    descEn: "Run reconciled hierarchical time-series forecasting with conformal bounds",
  },
  FMU_CO_SIM: {
    zh: "物理仿真",
    en: "Co-Simulation",
    descZh: "加载受控 FMI 2.0/3.0 物理模型执行协同仿真",
    descEn: "Execute controlled FMI 2.0/3.0 physical model co-simulation",
  },
};

export function resolveOperatorTitle(
  spec: OperatorSpecDto,
  isZh: boolean
): string {
  const entry = OPERATOR_I18N[spec.kind];
  if (!isZh && entry) {
    return entry.en;
  }
  const cleaned = spec.display_name.replace(/\s*\([A-Z_]+\)\s*$/, "").trim();
  return cleaned || entry?.zh || spec.kind;
}

export function resolveOperatorDesc(
  spec: OperatorSpecDto,
  isZh: boolean
): string {
  const entry = OPERATOR_I18N[spec.kind];
  if (!isZh && entry) {
    return entry.descEn;
  }
  return spec.description || entry?.descZh || "";
}

export interface DraggingOperatorMeta {
  readonly kind: FlowOperator;
  readonly label: string;
}

let activeDraggedOperator: DraggingOperatorMeta | null = null;

export function getActiveDraggedOperator(): DraggingOperatorMeta | null {
  return activeDraggedOperator;
}

export function setActiveDraggedOperator(
  meta: DraggingOperatorMeta | null
): void {
  activeDraggedOperator = meta;
}

export function clearActiveDraggedOperator(): void {
  activeDraggedOperator = null;
}

export function renderOperatorIcon(
  kind: FlowOperator,
  className = "h-3.5 w-3.5"
) {
  switch (kind) {
    case "SOURCE_INGEST":
      return <Database className={className} />;
    case "SQL_TRANSFORM":
      return <Code2 className={className} />;
    case "LLM_EXTRACT":
      return <Sparkles className={className} />;
    case "XBLUE_MAP":
      return <Network className={className} />;
    case "AGG_TRIGGER":
      return <Calculator className={className} />;
    case "CAUSAL_SIM":
      return <GitBranch className={className} />;
    case "HUMAN_APPROVAL":
      return <UserCheck className={className} />;
    case "ACTION_EMIT":
      return <Send className={className} />;
    case "HTTP_CALL":
      return <Globe className={className} />;
    case "AGENT_TASK":
      return <Bot className={className} />;
    case "TABULAR_SCORE":
      return <Calculator className={className} />;
    case "PANEL_REPLAY":
      return <GitBranch className={className} />;
    case "OPTIMIZE_SOLVE":
      return <Target className={className} />;
    case "CAUSAL_RCA":
      return <GitFork className={className} />;
    case "ENTITY_RESOLVE":
      return <Layers className={className} />;
    case "FORECAST_SERIES":
      return <TrendingUp className={className} />;
    case "FMU_CO_SIM":
      return <Cpu className={className} />;
  }
}

export interface OperatorPaletteProps {
  operators: OperatorSpecDto[];
  onAddOperator: (spec: OperatorSpecDto) => void;
}

export function OperatorPalette({
  operators,
  onAddOperator,
}: OperatorPaletteProps) {
  const { isZh, tx } = useI18n();
  const { can } = usePrincipal();
  const canEdit = can("FLOW_EDIT");

  const [search, setSearch] = useState("");

  const effectiveOperators = useMemo(() => {
    const existingKinds = new Set(operators.map((op) => op.kind));
    const missingScience = FALLBACK_OPERATOR_SPECS.filter(
      (spec) =>
        (SCIENCE_FLOW_OPERATORS as readonly string[]).includes(spec.kind) &&
        !existingKinds.has(spec.kind)
    );
    return missingScience.length > 0
      ? [...operators, ...missingScience]
      : operators;
  }, [operators]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return effectiveOperators;
    return effectiveOperators.filter((op) => {
      const title = resolveOperatorTitle(op, isZh).toLowerCase();
      const desc = resolveOperatorDesc(op, isZh).toLowerCase();
      return (
        op.kind.toLowerCase().includes(q) ||
        title.includes(q) ||
        desc.includes(q)
      );
    });
  }, [effectiveOperators, isZh, search]);

  return (
    <div
      className="flex flex-col h-full min-h-0 rounded-md border border-border bg-card text-card-foreground overflow-hidden"
      data-testid="axflow-operator-palette"
    >
      <div className="p-2.5 border-b border-border space-y-2 shrink-0">
        <div className="flex items-center justify-between">
          <span className="text-xs font-semibold tracking-tight">
            {tx("算子组件库", "Operators")}
          </span>
          <StatText label="" value={effectiveOperators.length} />
        </div>
        <div className="relative">
          <Search className="h-3.5 w-3.5 text-muted-foreground absolute left-2.5 top-2 pointer-events-none" />
          <Input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={tx("搜索算子…", "Search operators…")}
            className="h-7 pl-8 text-xs"
            data-testid="operator-palette-search"
          />
        </div>
      </div>

      {/* Compact Single-Row Draggable List (Long descriptions in native Tooltip) */}
      <div className="flex-1 min-h-0 overflow-y-auto p-1.5 pb-3 space-y-0.5">
        {filtered.map((spec) => {
          const title = resolveOperatorTitle(spec, isZh);
          const desc = resolveOperatorDesc(spec, isZh);
          const isScience = (SCIENCE_FLOW_OPERATORS as readonly string[]).includes(
            spec.kind
          );
          const tip = desc ? `${title} (${spec.kind})\n${desc}` : `${title} (${spec.kind})`;
          return (
            <div
              key={spec.kind}
              title={tip}
              draggable={canEdit}
              onDragStart={(e) => {
                if (!canEdit) return;
                setActiveDraggedOperator({ kind: spec.kind, label: title });
                e.dataTransfer.setData(
                  "application/axflow-operator",
                  spec.kind
                );
                e.dataTransfer.effectAllowed = "move";
              }}
              onDragEnd={() => {
                clearActiveDraggedOperator();
              }}
              data-testid={`palette-item-${spec.kind}`}
              className={cn(
                "group flex items-center justify-between gap-2 rounded-md px-2 py-1.5 transition-colors hover:bg-hover-bg",
                canEdit && "cursor-grab active:cursor-grabbing"
              )}
            >
              <div
                className="flex items-center gap-2 min-w-0 flex-1"
                data-testid={`axflow-op-card-${spec.kind}`}
              >
                <span className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded bg-xblue-soft/75 text-xblue">
                  {renderOperatorIcon(spec.kind)}
                </span>
                <div className="min-w-0 flex items-center gap-1.5">
                  <div className="truncate text-xs font-medium leading-tight text-foreground">
                    {title}
                  </div>
                  {isScience && (
                    <Badge
                      variant="xblue"
                      className="px-1 py-0 text-[9px] leading-4"
                    >
                      {tx("科学", "Sci")}
                    </Badge>
                  )}
                </div>
              </div>

              {canEdit && (
                <button
                  type="button"
                  data-testid={`palette-add-${spec.kind}`}
                  onClick={() => onAddOperator(spec)}
                  title={tx(`添加 ${title}`, `Add ${title}`)}
                  aria-label={tx(`添加 ${title}`, `Add ${title}`)}
                  className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:text-xblue hover:bg-xblue-soft-hover transition-colors cursor-pointer"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
          );
        })}

        {filtered.length === 0 && (
          <div className="py-8 text-center text-xs text-muted-foreground">
            {tx("无匹配算子", "No matching operators")}
          </div>
        )}
      </div>
    </div>
  );
}
