import type { BilingualLabel } from "./enums";
import type { Locale } from "./index";

/**
 * Phase 7 (Step 51) bilingual enum labels for xBlueStudio, xBlueGraph,
 * AnalyticsStudio forecasting, H3 spatial heatmap, and document parser routing.
 */
export const V7_STUDIO_GRAPH_ENUM_LABELS: Readonly<
  Record<string, BilingualLabel>
> = {
  // Document Parser Engines
  AUTO: { zh: "自动分流", en: "Auto Route" },
  PYMUPDF: { zh: "高速文本", en: "Fast Text" },
  MINERU: { zh: "深度版面公式", en: "Deep Layout & Formula" },
  DOCLING: { zh: "标准解析", en: "Standard Parse" },

  // Probabilistic Entity Resolution
  DEDUPE: { zh: "同源去重", en: "Deduplicate" },
  LINK: { zh: "跨表链接", en: "Cross-Link" },
  PENDING: { zh: "待审核", en: "Pending" },
  MERGED: { zh: "已合并", en: "Merged" },
  BRIDGED: { zh: "已桥接", en: "Bridged" },
  REJECTED: { zh: "已忽略", en: "Rejected" },
  EXACT: { zh: "精确匹配", en: "Exact Match" },
  JARO_WINKLER: { zh: "文本相似度", en: "Jaro-Winkler" },
  LEVENSHTEIN: { zh: "编辑距离", en: "Levenshtein" },
  NUMERIC_TOLERANCE: { zh: "数值容差", en: "Numeric Tolerance" },

  // Standard Schema Interop Formats
  LINKML_YAML: { zh: "LinkML YAML", en: "LinkML YAML" },
  OWL_TURTLE: { zh: "OWL Turtle", en: "OWL Turtle" },
  JSON_SCHEMA: { zh: "JSON Schema", en: "JSON Schema" },
  SHACL: { zh: "SHACL 约束", en: "SHACL Shapes" },
  PROPOSED: { zh: "待确认草稿", en: "Proposed Draft" },
  CONFIRMED: { zh: "已确认", en: "Confirmed" },

  // Scientific Graph Algorithms & Execution Backends
  LEIDEN_MULTIPLEX: { zh: "多层社区", en: "Multiplex Community" },
  TEMPORAL_MOTIF: { zh: "时序模式", en: "Temporal Motif" },
  MAX_FLOW_MIN_CUT: { zh: "最大流瓶颈", en: "Max Flow Bottleneck" },
  HYPERGRAPH_CENTRALITY: { zh: "超图中心性", en: "Hypergraph Centrality" },
  NESTED_SBM: { zh: "层次分块", en: "Nested Block Model" },
  WEIGHTED_BETWEENNESS_APPROX: { zh: "加权介数", en: "Weighted Betweenness" },
  PETGRAPH_MEMORY: { zh: "内存", en: "Memory" },
  DUCKDB_PUSHDOWN: { zh: "湖仓下推", en: "Lakehouse Pushdown" },
  DUCKPGQ_CSR: { zh: "CSR", en: "CSR" },
  SIDECAR_SCIENCE: { zh: "科学计算", en: "Science Engine" },

  // Conformal & Hierarchical Time-Series Forecasting
  AUTO_ARIMA: { zh: "自动自回归", en: "Auto ARIMA" },
  AUTO_ETS: { zh: "指数平滑", en: "Auto ETS" },
  AUTO_THETA: { zh: "趋势外推", en: "Auto Theta" },
  SEASONAL_NAIVE: { zh: "季节基线", en: "Seasonal Naive" },
  LIGHTGBM_CONFORMAL: { zh: "梯度提升共形", en: "LightGBM Conformal" },
  NONE: { zh: "不协调", en: "None" },
  BOTTOM_UP: { zh: "自底向上", en: "Bottom-Up" },
  TOP_DOWN: { zh: "自顶向下", en: "Top-Down" },
  MINT_SHRINK: { zh: "最小迹收缩", en: "MinT Shrink" },
};

/**
 * Plain-language domain terminology constants for Phase 7 UI components.
 */
export const V7_STUDIO_GRAPH_TERMS: Readonly<Record<string, BilingualLabel>> = {
  entityResolution: { zh: "实体对齐", en: "Entity Match" },
  standardSchema: { zh: "标准模式", en: "Standard Schema" },
  recursiveRule: { zh: "递归试算", en: "Recursive Rules" },
  temporalWindow: { zh: "时间窗", en: "Time Window" },
  h3Heatmap: { zh: "六边形热力", en: "H3 Heatmap" },
  conformalBand: { zh: "共形置信带", en: "Conformal Band" },
  forecastTab: { zh: "时序预测", en: "Forecast" },
  reconciliationCheck: { zh: "层级加总校验", en: "Hierarchy Check" },
  parserMode: { zh: "解析模式", en: "Parser Mode" },
  markdownRestore: { zh: "公式表格还原", en: "Formula & Table Preview" },
};

export function translateV7StudioGraphEnum(
  code: string | null | undefined,
  locale: Locale
): string {
  if (!code) return "-";
  const trimmed = code.trim();
  if (!trimmed) return "-";
  const entry =
    V7_STUDIO_GRAPH_ENUM_LABELS[trimmed] ??
    V7_STUDIO_GRAPH_ENUM_LABELS[trimmed.toUpperCase()];
  if (entry) {
    return locale === "zh-CN" ? entry.zh : entry.en;
  }
  return trimmed;
}

export function getV7Term(
  key: keyof typeof V7_STUDIO_GRAPH_TERMS,
  locale: Locale
): string {
  const entry = V7_STUDIO_GRAPH_TERMS[key];
  if (!entry) return String(key);
  return locale === "zh-CN" ? entry.zh : entry.en;
}
